import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/connection/background_check.dart';
import 'package:mobile/features/connection/connection_controller.dart';

import 'connection_test.dart' show FakeTransport, MemoryStorage;

import 'package:mobile/features/connection/notify_channel.dart';
import 'package:shared_preferences/shared_preferences.dart';

Future<String> message(NotifyChannel channel, int rev) async {
  final box = await Chacha20.poly1305Aead().encrypt(
    utf8.encode(
      jsonEncode({
        'v': 1,
        'rev': rev,
        'origin': 'https://example.org',
        'issued_at': 1,
      }),
    ),
    secretKey: SecretKey(channel.key),
    nonce: List.filled(12, 2),
    aad: utf8.encode(channel.topic),
  );
  return base64Url
      .encode([...box.nonce, ...box.cipherText, ...box.mac.bytes])
      .replaceAll('=', '');
}

void main() {
  test('authenticated stale frame is ignored after home refresh', () async {
    SharedPreferences.setMockInitialValues({notifyEnabledKey: true});
    final transport = FakeTransport()
      ..publicOrigin = 'https://new.example'
      ..tunnelRev = 5;
    final controller = ConnectionController(
      transport: transport,
      storage: MemoryStorage(),
    );
    await controller.pair(
      PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
    );
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    final channel = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      'topic',
      List.filled(32, 1),
    );
    server.listen((request) async {
      request.response.write(
        '${jsonEncode({'event': 'message', 'message': await message(channel, 4)})}\n',
      );
      await request.response.close();
    });
    final prefs = await SharedPreferences.getInstance();
    expect(
      await latestPayload(channel, prefs.getInt('notify_rev') ?? 0),
      isNull,
    );
    expect(prefs.getString('home_public_origin'), 'https://new.example');
  });
  test('live fallback suppresses a cached background frame, not the next revision', () async {
    SharedPreferences.setMockInitialValues({notifyEnabledKey: true});
    final transport = FakeTransport()
      ..tunnelRev = 1
      ..tunnelNotificationsEnabled = true;
    final controller = ConnectionController(
      transport: transport,
      storage: MemoryStorage(),
      discover: () async => [],
    );
    await controller.pair(
      PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
    );
    transport
      ..tunnelRev = null
      ..tunnelNotifyFloor = 2
      ..publicOrigin = 'https://relay.example';
    await controller.reconnect();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    final channel = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      'topic',
      List.filled(32, 1),
    );
    var rev = 2;
    server.listen((request) async {
      request.response.write(
        '${jsonEncode({'event': 'message', 'message': await message(channel, rev)})}\n',
      );
      await request.response.close();
    });
    final prefs = await SharedPreferences.getInstance();
    var count = 0;
    Future<void> notify() async {
      count++;
    }

    expect(await backgroundCheck(channel, prefs, notify), isFalse);
    expect(count, 0);
    rev = 3;
    expect(await backgroundCheck(channel, prefs, notify), isTrue);
    expect(count, 1);
  });
  test('home watermark advanced during poll suppresses stale notification', () async {
    SharedPreferences.setMockInitialValues({notifyEnabledKey: true});
    final prefs = await SharedPreferences.getInstance();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    final channel = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      'topic',
      List.filled(32, 1),
    );
    final started = Completer<void>();
    final release = Completer<void>();
    server.listen((request) async {
      started.complete();
      await release.future;
      request.response.write(
        '${jsonEncode({'event': 'message', 'message': await message(channel, 4)})}\n',
      );
      await request.response.close();
    });
    var notified = false;
    final check = backgroundCheck(channel, prefs, () async {
      notified = true;
    });
    await started.future;
    await prefs.setInt('notify_rev', 5);
    release.complete();
    expect(await check, isFalse);
    expect(notified, isFalse);
  });
  test('re-pair during poll discards old result and preserves new watermark', () async {
    SharedPreferences.setMockInitialValues({notifyEnabledKey: true});
    final prefs = await SharedPreferences.getInstance();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    final old = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      'old',
      List.filled(32, 1),
    );
    final next = NotifyChannel(old.url, 'new', List.filled(32, 2));
    var current = old;
    final started = Completer<void>();
    final release = Completer<void>();
    server.listen((request) async {
      final isOld = request.uri.path.contains('/old/');
      if (isOld) {
        started.complete();
        await release.future;
      }
      request.response.write(
        '${jsonEncode({'event': 'message', 'message': await message(isOld ? old : next, isOld ? 100 : 1)})}\n',
      );
      await request.response.close();
    });
    var count = 0;
    Future<void> notify() async {
      count++;
    }

    final pending = backgroundCheck(
      old,
      prefs,
      notify,
      isCurrent: () async => identical(current, old),
    );
    await started.future;
    current = next;
    await prefs.remove('notify_rev');
    release.complete();
    expect(await pending, isFalse);
    expect(count, 0);
    expect(
      await backgroundCheck(
        next,
        prefs,
        notify,
        isCurrent: () async => identical(current, next),
      ),
      isTrue,
    );
    expect(count, 1);
  });
  test('old notification completion cannot suppress new enrollment', () async {
    SharedPreferences.setMockInitialValues({notifyEnabledKey: true});
    final prefs = await SharedPreferences.getInstance();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    final old = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      'old',
      List.filled(32, 1),
    );
    final next = NotifyChannel(old.url, 'new', List.filled(32, 2));
    server.listen((request) async {
      final isOld = request.uri.path.contains('/old/');
      request.response.write(
        '${jsonEncode({'event': 'message', 'message': await message(isOld ? old : next, isOld ? 100 : 1)})}\n',
      );
      await request.response.close();
    });
    final started = Completer<void>();
    final release = Completer<void>();
    final pending = backgroundCheck(old, prefs, () async {
      started.complete();
      await release.future;
    }, isCurrent: () async => true);
    await started.future;
    release.complete();
    await pending;
    var calls = 0;
    expect(
      await backgroundCheck(next, prefs, () async {
        calls++;
      }, isCurrent: () async => true),
      isTrue,
    );
    expect(calls, 1);
  });
}

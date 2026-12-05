import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/connection/background_check.dart';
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
  test('re-pair during poll discards old result and preserves new watermark', () async {
    SharedPreferences.setMockInitialValues({});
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
    SharedPreferences.setMockInitialValues({});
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

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/connection/notify_channel.dart';

void main() {
  final vector = jsonDecode(
    File('../../tests/support/notify_vector.json').readAsStringSync(),
  ) as Map<String, dynamic>;
  final key = base64Url.decode(base64Url.normalize(vector['key'] as String));
  final channel = NotifyChannel(
    Uri.parse('http://127.0.0.1'),
    vector['topic'] as String,
    key,
  );
  Future<String> seal(Map<String, Object> payload, {List<int>? useKey}) async {
    final box = await Chacha20.poly1305Aead().encrypt(
      utf8.encode(jsonEncode(payload)),
      secretKey: SecretKey(useKey ?? key),
      nonce: List.filled(12, 7),
      aad: utf8.encode(channel.topic),
    );
    return base64Url
        .encode([...box.nonce, ...box.cipherText, ...box.mac.bytes])
        .replaceAll('=', '');
  }

  Map<String, Object> payload(
    int rev, {
    String origin = 'https://example.com',
    int version = 1,
  }) => {'v': version, 'rev': rev, 'origin': origin, 'issued_at': 1700000000};
  test('opens_rust_vector', () async {
    final result = await openMessage(channel, vector['message'] as String);
    expect(result?.rev, 42);
    expect(result?.origin, 'https://example.trycloudflare.com');
    expect(result?.issuedAt, 1700000000);
  });
  test('ignores_stale_and_forged_messages', () async {
    final messages = [
      await seal(payload(3)),
      await seal(payload(5)),
      'junk',
      await seal(payload(9), useKey: List.filled(32, 1)),
    ];
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    server.listen((request) async {
      expect(request.uri.path, '/${channel.topic}/json');
      expect(request.uri.queryParameters, {'poll': '1', 'since': '12h'});
      request.response.writeln(
        jsonEncode({'event': 'open', 'message': await seal(payload(99))}),
      );
      for (final message in messages) {
        request.response.writeln(
          jsonEncode({'event': 'message', 'message': message}),
        );
      }
      await request.response.close();
    });
    final local = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      channel.topic,
      key,
    );
    try {
      expect((await latestPayload(local, 4))?.rev, 5);
      expect(await latestPayload(local, 5), isNull);
    } finally {
      await server.close(force: true);
    }
  });
  test(
    'selects highest among multiple eligible messages, not first or last',
    () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      server.listen((request) async {
        for (final rev in [5, 8, 6]) {
          request.response.writeln(
            jsonEncode({
              'event': 'message',
              'message': await seal(payload(rev)),
            }),
          );
        }
        await request.response.close();
      });
      try {
        final local = NotifyChannel(
          Uri.parse('http://127.0.0.1:${server.port}'),
          channel.topic,
          key,
        );
        expect((await latestPayload(local, 4))?.rev, 8);
      } finally {
        await server.close(force: true);
      }
    },
  );
  test('rejects_non_https_origin_and_unknown_version', () async {
    expect(
      await openMessage(
        channel,
        await seal(payload(1, origin: 'http://example.com')),
      ),
      isNull,
    );
    expect(
      await openMessage(channel, await seal(payload(1, version: 2))),
      isNull,
    );
  });
  test('non-200 body is released without closing injected client', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    var requests = 0;
    server.listen((request) async {
      requests++;
      if (requests == 1) {
        request.response.statusCode = 503;
        request.response.write('unavailable');
        await request.response.flush();
      } else {
        request.response.write('ok');
        await request.response.close();
      }
    });
    final client = HttpClient();
    final local = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      channel.topic,
      key,
    );
    try {
      expect(
        await latestPayload(
          local,
          0,
          client: client,
          timeout: const Duration(seconds: 2),
        ),
        isNull,
      );
      final request = await client.getUrl(
        Uri.parse('http://127.0.0.1:${server.port}/next'),
      );
      final response = await request.close();
      expect(await utf8.decoder.bind(response).join(), 'ok');
    } finally {
      client.close(force: true);
      await server.close(force: true);
    }
  });
  test('stalled body is cancelled at the deadline', () async {
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    server.listen((request) async {
      request.response.writeln(
        jsonEncode({'event': 'message', 'message': await seal(payload(5))}),
      );
      await request.response.flush();
    });
    final local = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      channel.topic,
      key,
    );
    try {
      await expectLater(
        latestPayload(local, 0, timeout: const Duration(milliseconds: 100)),
        throwsA(isA<TimeoutException>()),
      );
    } finally {
      await server.close(force: true);
    }
  });
}

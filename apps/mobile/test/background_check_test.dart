import 'dart:convert';
import 'dart:io';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/connection/background_check.dart';
import 'package:mobile/features/connection/notify_channel.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  test('background_check_notifies_once_per_rev', () async {
    SharedPreferences.setMockInitialValues({});
    final prefs = await SharedPreferences.getInstance();
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    final channel = NotifyChannel(
      Uri.parse('http://127.0.0.1:${server.port}'),
      'topic',
      List.filled(32, 1),
    );
    var rev = 3;
    var empty = true;
    var requests = 0;
    server.listen((request) async {
      requests++;
      if (!empty) {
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
        final frame = base64Url
            .encode([...box.nonce, ...box.cipherText, ...box.mac.bytes])
            .replaceAll('=', '');
        request.response.write(
          '${jsonEncode({'event': 'message', 'message': frame})}\n',
        );
      }
      await request.response.close();
    });
    var calls = 0;
    Future<void> notify() async {
      calls++;
    }

    expect(await backgroundCheck(channel, prefs, notify), isFalse);
    expect(requests, 0, reason: 'a stored channel is not opt-in');
    await prefs.setBool('notify_enabled', true);
    expect(await backgroundCheck(channel, prefs, notify), isFalse);
    expect(calls, 0);
    empty = false;
    await prefs.setInt('notify_rev', 3);
    expect(await backgroundCheck(channel, prefs, notify), isFalse);
    expect(calls, 0);
    await prefs.remove('notify_rev');
    expect(await backgroundCheck(channel, prefs, notify), isTrue);
    expect(await backgroundCheck(channel, prefs, notify), isFalse);
    expect(calls, 1);
    rev = 4;
    expect(await backgroundCheck(channel, prefs, notify), isTrue);
    expect(await backgroundCheck(channel, prefs, notify), isFalse);
    expect(calls, 2);
  });
}

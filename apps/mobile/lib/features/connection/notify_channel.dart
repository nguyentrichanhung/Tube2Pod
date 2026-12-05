import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

class NotifyChannel {
  NotifyChannel(this.url, this.topic, this.key);
  final Uri url;
  final String topic;
  final List<int> key;
  factory NotifyChannel.fromJson(Map<String, dynamic> json) => NotifyChannel(
    Uri.parse(json['url'] as String),
    json['topic'] as String,
    base64Url.decode(base64Url.normalize(json['key'] as String)),
  );
  Map<String, dynamic> toJson() => {
    'url': url.toString(),
    'topic': topic,
    'key': base64Url.encode(key).replaceAll('=', ''),
  };
}

class NotifyPayload {
  NotifyPayload(this.rev, this.origin, this.issuedAt);
  final int rev;
  final String origin;
  final int issuedAt;
}

Future<NotifyPayload?> openMessage(NotifyChannel c, String message) async {
  try {
    final frame = base64Url.decode(base64Url.normalize(message));
    if (frame.length < 28 || c.key.length != 32) return null;
    final plain = await Chacha20.poly1305Aead().decrypt(
      SecretBox(
        frame.sublist(12, frame.length - 16),
        nonce: frame.sublist(0, 12),
        mac: Mac(frame.sublist(frame.length - 16)),
      ),
      secretKey: SecretKey(c.key),
      aad: utf8.encode(c.topic),
    );
    final data = jsonDecode(utf8.decode(plain)) as Map<String, dynamic>;
    final origin = data['origin'];
    if (data['v'] != 1 ||
        data['rev'] is! int ||
        (data['rev'] as int) < 0 ||
        data['issued_at'] is! int ||
        origin is! String) {
      return null;
    }
    final uri = Uri.tryParse(origin);
    if (uri == null ||
        uri.scheme != 'https' ||
        uri.host.isEmpty ||
        uri.userInfo.isNotEmpty ||
        uri.hasQuery ||
        uri.hasFragment ||
        (uri.path.isNotEmpty && uri.path != '/')) {
      return null;
    }
    return NotifyPayload(data['rev'] as int, origin, data['issued_at'] as int);
  } catch (_) {
    return null;
  }
}

Future<NotifyPayload?> latestPayload(
  NotifyChannel c,
  int knownRev, {
  HttpClient? client,
  Duration timeout = const Duration(seconds: 10),
}) async {
  final owned = client == null;
  client ??= HttpClient();
  HttpClientRequest? request;
  StreamSubscription<List<int>>? subscription;
  Completer<void>? bodyDone;
  final result = Completer<NotifyPayload?>();
  final timer = Timer(timeout, () {
    if (result.isCompleted) return;
    result.completeError(
      TimeoutException('Notification poll timed out', timeout),
    );
    request?.abort();
    unawaited(subscription?.cancel());
    if (bodyDone != null && !bodyDone!.isCompleted) {
      bodyDone!.completeError(
        TimeoutException('Notification poll timed out', timeout),
      );
    }
  });
  Future<void> poll() async {
    try {
      final path =
          '${c.url.path.replaceFirst(RegExp(r'/$'), '')}/${c.topic}/json';
      final uri = c.url.replace(
        path: path,
        queryParameters: {'poll': '1', 'since': '12h'},
      );
      request = await client!.getUrl(uri);
      if (result.isCompleted) {
        request!.abort();
        return;
      }
      request!.followRedirects = false;
      final response = await request!.close();
      if (result.isCompleted) return;
      if (response.statusCode != 200) {
        await response.listen((_) {}).cancel();
        if (result.isCompleted) return;
        result.complete(null);
        return;
      }
      final bytes = <int>[];
      final done = Completer<void>();
      bodyDone = done;
      subscription = response.listen(
        (chunk) {
          bytes.addAll(chunk);
          if (bytes.length > 1024 * 1024 && !done.isCompleted) {
            done.completeError(
              const FormatException('Notification response too large'),
            );
            unawaited(subscription?.cancel());
          }
        },
        onError: (Object error, StackTrace stack) {
          if (!done.isCompleted) done.completeError(error, stack);
        },
        onDone: () {
          if (!done.isCompleted) done.complete();
        },
      );
      await done.future;
      if (result.isCompleted) return;
      NotifyPayload? latest;
      for (final line in const LineSplitter().convert(utf8.decode(bytes))) {
        try {
          final event = jsonDecode(line);
          if (event is! Map ||
              event['event'] != 'message' ||
              event['message'] is! String) {
            continue;
          }
          final payload = await openMessage(c, event['message'] as String);
          if (payload != null && payload.rev > (latest?.rev ?? knownRev)) {
            latest = payload;
          }
        } catch (_) {}
      }
      if (!result.isCompleted) result.complete(latest);
    } catch (error, stack) {
      if (!result.isCompleted) result.completeError(error, stack);
    }
  }

  unawaited(poll());
  try {
    return await result.future;
  } finally {
    timer.cancel();
    await subscription?.cancel();
    if (owned) client.close(force: true);
  }
}

const notifyEnabledKey = 'notify_enabled';
const backgroundChannelKey = 'notify_channel_background';
const backgroundChannelOptions = IOSOptions(
  accessibility: KeychainAccessibility.first_unlock_this_device,
);

Future<void> syncBackgroundChannel(
  FlutterSecureStorage storage,
  String channel,
) async {
  if (await storage.read(
        key: backgroundChannelKey,
        iOptions: backgroundChannelOptions,
      ) !=
      channel) {
    await storage.write(
      key: backgroundChannelKey,
      value: channel,
      iOptions: backgroundChannelOptions,
    );
  }
}

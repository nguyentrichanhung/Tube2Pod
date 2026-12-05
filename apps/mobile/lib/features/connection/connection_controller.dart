import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';

import 'package:flutter/foundation.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:multicast_dns/multicast_dns.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../../platform/home_transport.dart';
import 'notify_channel.dart';

class PairEnvelopeV1 {
  PairEnvelopeV1(this.serverId, this.lanUri, this.serverKey, this.ticket);
  final String serverId, serverKey, ticket;
  final Uri lanUri;
  factory PairEnvelopeV1.parse(String raw) {
    final json = jsonDecode(raw) as Map<String, dynamic>;
    final uri = Uri.parse(json['lan_uri'] as String);
    final key = json['server_key'] as String;
    if (json['version'] != 1 ||
        uri.scheme != 'https' ||
        uri.host.isEmpty ||
        (json['server_id'] as String).isEmpty ||
        (json['ticket'] as String).isEmpty ||
        base64Url.decode(base64Url.normalize(key)).isEmpty ||
        (json['expires_at'] as num) <=
            DateTime.now().millisecondsSinceEpoch ~/ 1000) {
      throw const FormatException('Mã ghép không hợp lệ hoặc đã hết hạn');
    }
    return PairEnvelopeV1(
      json['server_id'] as String,
      uri,
      key,
      json['ticket'] as String,
    );
  }
}

enum ConnectionStatus { disconnected, lan, remote, revoked }

class ConnectionController extends ChangeNotifier {
  ConnectionController({
    HomeTransport? transport,
    FlutterSecureStorage? storage,
    this.discover,
  }) : transport = transport ?? HomeTransport(),
       storage = storage ?? const FlutterSecureStorage();
  final HomeTransport transport;
  final FlutterSecureStorage storage;
  final Future<List<Uri>> Function()? discover;
  ConnectionStatus status = ConnectionStatus.disconnected;
  bool notificationsEnabled = false;
  String? serverId, serverKey, credential, adminUri, publicOrigin;
  Uri? lanUri, currentUri;
  List<String> previousOrigins = const [];
  Map<String, String> get headers => {'Authorization': 'Bearer $credential'};
  HomeEndpoint endpoint(String path) => HomeEndpoint(
    uri: currentUri!.resolve(path),
    serverId: serverId!,
    serverKey: serverKey!,
  );
  Future<dynamic> request(
    String path, {
    String method = 'GET',
    Object? body,
  }) async {
    final result = await transport.request(
      endpoint(path),
      HomeRequest(
        method: method,
        headers: {
          ...headers,
          if (body != null) 'Content-Type': 'application/json',
        },
        body: body == null
            ? null
            : Uint8List.fromList(utf8.encode(jsonEncode(body))),
      ),
    );
    if (result.status == 401) {
      status = ConnectionStatus.revoked;
      notifyListeners();
    }
    if (result.status < 200 || result.status >= 300) {
      throw StateError('HTTP ${result.status}');
    }
    return jsonDecode(utf8.decode(result.body));
  }

  Future<void> _operationTail = Future.value();
  Future<T> synchronize<T>(Future<T> Function() action) async {
    final previous = _operationTail;
    final done = Completer<void>();
    _operationTail = done.future;
    try {
      await previous;
      return await action();
    } finally {
      done.complete();
    }
  }

  Future<void> pair(PairEnvelopeV1 envelope) =>
      synchronize(() => _pair(envelope));
  Future<void> _pair(PairEnvelopeV1 envelope) async {
    final response = await transport.request(
      HomeEndpoint(
        uri: envelope.lanUri.resolve('/v1/pair'),
        serverId: envelope.serverId,
        serverKey: envelope.serverKey,
      ),
      HomeRequest(
        method: 'POST',
        headers: const {'Content-Type': 'application/json'},
        body: Uint8List.fromList(
          utf8.encode(
            jsonEncode({'ticket': envelope.ticket, 'label': 'Điện thoại'}),
          ),
        ),
      ),
    );
    if (response.status != 200) {
      throw StateError(
        response.status == 409 || response.status == 410
            ? 'Mã đã dùng hoặc hết hạn. Tạo mã mới trên máy chủ.'
            : 'Không ghép được (HTTP ${response.status}).',
      );
    }
    final grant =
        jsonDecode(utf8.decode(response.body)) as Map<String, dynamic>;
    if (grant['server_id'] != envelope.serverId ||
        grant['credential'] is! String ||
        (grant['credential'] as String).isEmpty) {
      throw StateError('Danh tính máy chủ không khớp');
    }
    // A new device credential must never reuse the previous device's opt-in or channel.
    final prefs = await SharedPreferences.getInstance();
    await _setNotificationOptIn(prefs, false);
    await storage.write(
      key: backgroundChannelKey,
      value: null,
      iOptions: backgroundChannelOptions,
    );
    await storage.write(key: 'notify_channel', value: null);
    await prefs.remove('notify_rev');
    await prefs.remove('notify_notified_rev');
    await prefs.remove('home_public_origin');
    await prefs.remove('notify_pending');
    final sameHome = serverId == envelope.serverId;
    serverId = envelope.serverId;
    serverKey = envelope.serverKey;
    lanUri = envelope.lanUri;
    currentUri = lanUri;
    credential = grant['credential'] as String;
    await _save();
    await _check(retainRepairOrigins: sameHome);
  }

  Future<void> _save() => storage.write(
    key: 'home',
    value: jsonEncode({
      'server_id': serverId,
      'server_key': serverKey,
      'lan_uri': lanUri.toString(),
      'admin_uri': adminUri,
      'credential': credential,
    }),
  );

  Future<void> _check({
    bool remote = false,
    bool retainRepairOrigins = true,
  }) async {
    final data = await request('/v1/connection') as Map<String, dynamic>;
    if (data['server_id'] != serverId) {
      throw const FormatException('Danh tính máy chủ không khớp');
    }
    adminUri = data['admin_uri'] as String?;
    publicOrigin = data['public_origin'] as String?;
    previousOrigins =
        (data['previous_public_origins'] as List?)?.cast<String>().toList() ??
        const [];
    final prefs = await SharedPreferences.getInstance();
    final enableNotifications = data['tunnel_notifications_enabled'] == true;
    if (!enableNotifications) await _setNotificationOptIn(prefs, false);
    try {
      // During a tunnel outage the fallback may have no history of its own.
      // Keep known origins for repair, not as the current effective address.
      final origins = {
        ?publicOrigin,
        ...previousOrigins,
        if (retainRepairOrigins &&
            data['tunnel_rev'] == null &&
            (enableNotifications || data['tunnel_notify_floor'] is int))
          ...?prefs.getStringList('home_feed_origins'),
      };
      if (!await prefs.setStringList('home_feed_origins', origins.toList())) {
        throw StateError('Không lưu được địa chỉ máy nhà');
      }
    } catch (_) {
      status = ConnectionStatus.disconnected;
      notifyListeners();
      await prefs.reload();
      rethrow;
    }
    // A fallback can retire announcements without claiming their origin.
    final rev = data['tunnel_rev'] ?? data['tunnel_notify_floor'];
    if (rev is int && rev > (prefs.getInt('notify_rev') ?? 0)) {
      if (!await prefs.setInt('notify_rev', rev)) {
        throw StateError('Không lưu được phiên bản');
      }
    }
    if (publicOrigin != null) {
      if (!await prefs.setString('home_public_origin', publicOrigin!)) {
        throw StateError('Không lưu được địa chỉ');
      }
    } else {
      await prefs.remove('home_public_origin');
    }
    await _save();
    if (enableNotifications) {
      if (!remote) await _enrollNotifications();
      await _setNotificationOptIn(prefs, true);
    }
    status = remote ? ConnectionStatus.remote : ConnectionStatus.lan;
    notifyListeners();
  }

  Future<void> _setNotificationOptIn(
    SharedPreferences prefs,
    bool enabled,
  ) async {
    if ((prefs.getBool(notifyEnabledKey) ?? false) != enabled &&
        !await prefs.setBool(notifyEnabledKey, enabled)) {
      await prefs.reload();
      throw StateError('Không lưu được cài đặt thông báo');
    }
    notificationsEnabled = enabled;
  }

  Future<void> _enrollNotifications() async {
    try {
      final existing = await storage.read(key: 'notify_channel');
      if (existing != null) {
        await syncBackgroundChannel(storage, existing);
        return;
      }
      final response = await transport
          .request(endpoint('/v1/notify'), HomeRequest(headers: headers))
          .timeout(const Duration(seconds: 10));
      if (response.status != 200) return;
      final channel = NotifyChannel.fromJson(
        jsonDecode(utf8.decode(response.body)) as Map<String, dynamic>,
      );
      if (channel.key.length != 32 ||
          !RegExp(r'^t2p-[A-Za-z0-9_-]{21}[AQgw]$').hasMatch(channel.topic) ||
          !channel.url.hasAuthority ||
          !['http', 'https'].contains(channel.url.scheme) ||
          channel.url.userInfo.isNotEmpty ||
          channel.url.hasQuery ||
          channel.url.hasFragment) {
        return;
      }
      final encoded = jsonEncode(channel.toJson());
      await storage.write(key: 'notify_channel', value: encoded);
      await syncBackgroundChannel(storage, encoded);
    } catch (_) {
      // An older server or transient failure must not prevent LAN connection.
    }
  }

  Future<void> reconnect() => synchronize(_reconnect);
  Future<void> _reconnect() async {
    if (credential == null) {
      final saved = await storage.read(key: 'home');
      if (saved == null) return;
      final data = jsonDecode(saved) as Map<String, dynamic>;
      serverId = data['server_id'] as String;
      serverKey = data['server_key'] as String;
      lanUri = Uri.parse(data['lan_uri'] as String);
      adminUri = data['admin_uri'] as String?;
      credential = data['credential'] as String;
    }
    final candidates = <Uri>[];
    final client = Platform.isAndroid
        ? MDnsClient(
            rawDatagramSocketFactory:
                (
                  host,
                  port, {
                  reuseAddress = true,
                  reusePort = false,
                  ttl = 1,
                }) => RawDatagramSocket.bind(
                  host,
                  port,
                  reuseAddress: reuseAddress,
                  reusePort: false,
                  ttl: ttl,
                ),
          )
        : MDnsClient();
    try {
      if (discover != null) {
        candidates.addAll(await discover!());
      } else if (Platform.isIOS) {
        final found = await const MethodChannel('tube2pod/discovery')
            .invokeListMethod<String>('discover', serverId);
        candidates.addAll((found ?? []).map(Uri.parse));
      } else {
        if (Platform.isAndroid) {
          await const MethodChannel('tube2pod/discovery')
              .invokeMethod<void>('start');
        }
        await client.start();
        await for (final ptr in client.lookup<PtrResourceRecord>(
          ResourceRecordQuery.serverPointer('_tube2pod._tcp.local'),
          timeout: const Duration(seconds: 2),
        )) {
          if (ptr.domainName != '$serverId._tube2pod._tcp.local' &&
              ptr.domainName != '$serverId._tube2pod._tcp.local.') {
            continue;
          }
          await for (final srv in client.lookup<SrvResourceRecord>(
            ResourceRecordQuery.service(ptr.domainName),
            timeout: const Duration(seconds: 1),
          )) {
            await for (final ip in client.lookup<IPAddressResourceRecord>(
              ResourceRecordQuery.addressIPv4(srv.target),
              timeout: const Duration(seconds: 1),
            )) {
              candidates.add(
                Uri(scheme: 'https', host: ip.address.address, port: srv.port),
              );
            }
          }
        }
      }
    } catch (_) {
    } finally {
      client.stop();
      if (Platform.isAndroid) {
        try {
          await const MethodChannel('tube2pod/discovery')
              .invokeMethod<void>('stop');
        } catch (_) {}
      }
    }
    candidates.add(lanUri!);
    for (final uri in candidates) {
      currentUri = uri;
      try {
        await _check();
        if (uri != lanUri) {
          lanUri = uri;
          await _save();
        }
        return;
      } on PlatformException catch (e) {
        if (e.code == 'identityMismatch') {
          status = ConnectionStatus.disconnected;
          notifyListeners();
          rethrow;
        }
        if (e.code != 'transportError') rethrow;
      } on FormatException {
        status = ConnectionStatus.disconnected;
        notifyListeners();
        rethrow;
      } catch (_) {
        if (status == ConnectionStatus.revoked) return;
        rethrow;
      }
    }
    final remote = Uri.tryParse(adminUri ?? '');
    if (remote != null && remote.scheme == 'https' && remote.host.isNotEmpty) {
      currentUri = remote;
      try {
        await _check(remote: true);
        return;
      } on PlatformException catch (e) {
        if (e.code != 'transportError') {
          status = ConnectionStatus.disconnected;
          notifyListeners();
          rethrow;
        }
      } on FormatException {
        status = ConnectionStatus.disconnected;
        notifyListeners();
        rethrow;
      } catch (_) {
        if (status == ConnectionStatus.revoked) return;
        rethrow;
      }
    }
    status = ConnectionStatus.disconnected;
    notifyListeners();
  }
}

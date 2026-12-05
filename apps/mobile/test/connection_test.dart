import 'dart:async';
import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:mobile/features/connection/connection_controller.dart';
import 'package:mobile/platform/home_transport.dart';
import 'package:shared_preferences/shared_preferences.dart';
// The platform fake is supplied transitively by shared_preferences.
// ignore: depend_on_referenced_packages
import 'package:shared_preferences_platform_interface/shared_preferences_platform_interface.dart';

class FailingOriginsStore extends InMemorySharedPreferencesStore {
  FailingOriginsStore()
    : super.withData({
        'flutter.home_feed_origins': ['https://old.example'],
      });
  bool fail = true;
  @override
  Future<bool> setValue(String valueType, String key, Object value) async {
    if (key == 'flutter.home_feed_origins' && fail) return false;
    return super.setValue(valueType, key, value);
  }
}

class MemoryStorage extends FlutterSecureStorage {
  final values = <String, String>{};
  String? get saved => values['home'];
  @override
  Future<void> write({
    required String key,
    required String? value,
    AppleOptions? iOptions,
    AndroidOptions? aOptions,
    LinuxOptions? lOptions,
    WebOptions? webOptions,
    AppleOptions? mOptions,
    WindowsOptions? wOptions,
  }) async {
    if (value == null) {
      values.remove(key);
    } else {
      values[key] = value;
    }
  }

  @override
  Future<String?> read({
    required String key,
    AppleOptions? iOptions,
    AndroidOptions? aOptions,
    LinuxOptions? lOptions,
    WebOptions? webOptions,
    AppleOptions? mOptions,
    WindowsOptions? wOptions,
  }) async => values[key];
}

class FakeTransport extends HomeTransport {
  String returnedId = 'home';
  bool mismatch = false;
  String? adminUri;
  String? publicOrigin;
  int? tunnelRev, tunnelNotifyFloor;
  bool? tunnelNotificationsEnabled;
  List<String> previousOrigins = [];
  bool omitOrigins = false;
  bool lanUnavailable = false;
  bool remoteMismatch = false;
  final paths = <String>[];
  final notifyHeaders = <Map<String, String>>[];
  Completer<void>? blockNotify;
  final notifyStarted = Completer<void>();
  int grants = 0;
  @override
  Future<HomeResponse> request(
    HomeEndpoint endpoint,
    HomeRequest request,
  ) async {
    paths.add(endpoint.uri.toString());
    if (remoteMismatch && endpoint.uri.host == 'remote.example') {
      throw PlatformException(code: 'identityMismatch');
    }
    if (lanUnavailable && endpoint.uri.host != 'remote.example') {
      throw PlatformException(code: 'transportError');
    }
    if (mismatch) throw PlatformException(code: 'identityMismatch');
    if (endpoint.uri.path == '/v1/notify') {
      notifyHeaders.add(request.headers);
      if (blockNotify != null) {
        if (!notifyStarted.isCompleted) notifyStarted.complete();
        await blockNotify!.future;
        blockNotify = null;
      }
      return HomeResponse(
        200,
        Uint8List.fromList(
          utf8.encode(
            jsonEncode({
              'url': 'https://ntfy.example',
              'topic': 't2p-AAECAwQFBgcICQoLDA0ODw',
              'key': base64Url
                  .encode(List<int>.filled(32, 1))
                  .replaceAll('=', ''),
            }),
          ),
        ),
      );
    }
    final body = endpoint.uri.path == '/v1/pair'
        ? {
            'server_id': returnedId,
            'credential': ++grants == 1 ? 'secret' : 'newsecret',
          }
        : {
            'server_id': returnedId,
            'admin_uri': adminUri,
            'public_origin': publicOrigin,
            'tunnel_rev': tunnelRev,
            'tunnel_notify_floor': tunnelNotifyFloor,
            if (tunnelNotificationsEnabled != null)
              'tunnel_notifications_enabled': tunnelNotificationsEnabled,
            if (!omitOrigins) 'previous_public_origins': previousOrigins,
          };
    return HomeResponse(200, Uint8List.fromList(utf8.encode(jsonEncode(body))));
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  setUp(() => SharedPreferences.setMockInitialValues({}));
  test('home refresh advances watermark and current origin', () async {
    final transport = FakeTransport()
      ..publicOrigin = 'https://old.example'
      ..tunnelRev = 4;
    final controller = ConnectionController(
      transport: transport,
      storage: MemoryStorage(),
      discover: () async => [],
    );
    await controller.pair(
      PairEnvelopeV1(
        'home',
        Uri.parse('https://192.168.1.5:1234'),
        'AQ',
        'ticket',
      ),
    );
    transport.publicOrigin = 'https://new.example';
    transport.tunnelRev = 8;
    await controller.reconnect();
    final prefs = await SharedPreferences.getInstance();
    expect(prefs.getInt('notify_rev'), 8);
    expect(prefs.getString('home_public_origin'), 'https://new.example');
    transport.tunnelRev = 3;
    await controller.reconnect();
    expect(prefs.getInt('notify_rev'), 8);
  });
  test(
    'enrolls notification channel on LAN once using device credential',
    () async {
      final transport = FakeTransport()..tunnelNotificationsEnabled = true;
      final storage = MemoryStorage();
      final controller = ConnectionController(
        transport: transport,
        storage: storage,
        discover: () async => [],
      );
      await controller.pair(
        PairEnvelopeV1(
          'home',
          Uri.parse('https://192.168.1.5:1234'),
          'AQ',
          'ticket',
        ),
      );
      expect(transport.notifyHeaders.single['Authorization'], 'Bearer secret');
      expect(
        jsonDecode(storage.values['notify_channel']!)['topic'],
        't2p-AAECAwQFBgcICQoLDA0ODw',
      );
      expect(
        storage.values['notify_channel_background'],
        storage.values['notify_channel'],
      );
      storage.values.remove('notify_channel_background');
      await controller.reconnect();
      expect(
        storage.values['notify_channel_background'],
        storage.values['notify_channel'],
      );
      expect(transport.notifyHeaders.length, 1);
    },
  );
  test('overlapping pair cannot install the previous device channel', () async {
    final transport = FakeTransport()
      ..tunnelNotificationsEnabled = true
      ..blockNotify = Completer<void>();
    final storage = MemoryStorage();
    final controller = ConnectionController(
      transport: transport,
      storage: storage,
    );
    final envelope = PairEnvelopeV1(
      'home',
      Uri.parse('https://192.168.1.5:1234'),
      'AQ',
      'ticket',
    );
    final first = controller.pair(envelope);
    await transport.notifyStarted.future;
    final second = controller.pair(envelope);
    transport.blockNotify!.complete();
    await Future.wait([first, second]);
    expect(transport.notifyHeaders.map((h) => h['Authorization']), [
      'Bearer secret',
      'Bearer newsecret',
    ]);
    expect(controller.credential, 'newsecret');
    expect(storage.values['notify_channel'], isNotNull);
  });
  test('older server without origins connects with empty history', () async {
    final controller = ConnectionController(
      transport: FakeTransport()..omitOrigins = true,
      storage: MemoryStorage(),
    );
    await controller.pair(
      PairEnvelopeV1(
        'home',
        Uri.parse('https://192.168.1.5:1234'),
        'AQ',
        'ticket',
      ),
    );
    expect(controller.previousOrigins, isEmpty);
    expect(controller.status, ConnectionStatus.lan);
  });
  test(
    'failed origin persistence leaves cached value unchanged and fails check',
    () async {
      SharedPreferencesStorePlatform.instance = FailingOriginsStore();
      final controller = ConnectionController(
        transport: FakeTransport()..publicOrigin = 'https://9.9.9.9',
        storage: MemoryStorage(),
      );
      await expectLater(
        controller.pair(
          PairEnvelopeV1(
            'home',
            Uri.parse('https://192.168.1.5:1234'),
            'AQ',
            'ticket',
          ),
        ),
        throwsStateError,
      );
      expect(controller.status, ConnectionStatus.disconnected);
      expect(
        (await SharedPreferences.getInstance()).getStringList(
          'home_feed_origins',
        ),
        ['https://old.example'],
      );
    },
  );
  test('failed reconnect persistence clears prior connected status', () async {
    final store = FailingOriginsStore()..fail = false;
    SharedPreferencesStorePlatform.instance = store;
    final controller = ConnectionController(
      transport: FakeTransport(),
      storage: MemoryStorage(),
      discover: () async => [],
    );
    await controller.pair(
      PairEnvelopeV1(
        'home',
        Uri.parse('https://192.168.1.5:1234'),
        'AQ',
        'ticket',
      ),
    );
    expect(controller.status, ConnectionStatus.lan);
    store.fail = true;
    await expectLater(controller.reconnect(), throwsStateError);
    expect(controller.status, ConnectionStatus.disconnected);
  });
  test('reads and stores home origins on connection', () async {
    final transport = FakeTransport()
      ..publicOrigin = 'https://9.9.9.9'
      ..previousOrigins = ['https://1.1.1.1'];
    final controller = ConnectionController(
      transport: transport,
      storage: MemoryStorage(),
    );
    await controller.pair(
      PairEnvelopeV1(
        'home',
        Uri.parse('https://192.168.1.5:1234'),
        'AQ',
        'ticket',
      ),
    );
    expect(controller.previousOrigins, ['https://1.1.1.1']);
    final prefs = await SharedPreferences.getInstance();
    expect(prefs.getStringList('home_feed_origins'), [
      'https://9.9.9.9',
      'https://1.1.1.1',
    ]);
  });
  test(
    'saves a verified remote address and uses it only when LAN is unavailable',
    () async {
      final transport = FakeTransport()..adminUri = 'https://remote.example';
      final storage = MemoryStorage();
      final first = ConnectionController(
        transport: transport,
        storage: storage,
      );
      await first.pair(
        PairEnvelopeV1(
          'home',
          Uri.parse('https://192.168.1.5:1234'),
          'AQ',
          'ticket',
        ),
      );
      expect(storage.saved, contains('remote.example'));
      transport.lanUnavailable = true;
      final restored = ConnectionController(
        transport: transport,
        storage: storage,
        discover: () async => [],
      );
      await restored.reconnect();
      expect(restored.status, ConnectionStatus.remote);
      expect(restored.currentUri!.host, 'remote.example');
      transport.remoteMismatch = true;
      await expectLater(
        restored.reconnect(),
        throwsA(isA<PlatformException>()),
      );
      expect(restored.status, ConnectionStatus.disconnected);
    },
  );
  test('rejects expired or invalid pairing envelopes', () {
    expect(
      () => PairEnvelopeV1.parse(
        '{"version":1,"server_id":"home","server_key":"AQ","ticket":"x","lan_uri":"https://home","expires_at":1}',
      ),
      throwsFormatException,
    );
    expect(
      () => PairEnvelopeV1.parse(
        '{"version":1,"server_id":"home","server_key":"AQ","ticket":"x","lan_uri":"http://home","expires_at":9999999999}',
      ),
      throwsFormatException,
    );
  });
  test('pairs with pinned endpoint and checks server identity before storing credential', () async {
    final transport = FakeTransport();
    final storage = MemoryStorage();
    final controller = ConnectionController(
      transport: transport,
      storage: storage,
    );
    final envelope = PairEnvelopeV1(
      'home',
      Uri.parse('https://192.168.1.5:1234'),
      'AQ',
      'ticket',
    );
    transport.returnedId = 'other';
    await expectLater(controller.pair(envelope), throwsStateError);
    expect(storage.saved, isNull);
    transport.returnedId = 'home';
    await controller.pair(envelope);
    expect(controller.status, ConnectionStatus.lan);
    expect(storage.saved, contains('secret'));
    expect(transport.paths.map((p) => Uri.parse(p).path), [
      '/v1/pair',
      '/v1/pair',
      '/v1/connection',
    ]);
  });
  test(
    'reconnect stops on pin mismatch and saves verified changed address',
    () async {
      final transport = FakeTransport();
      final storage = MemoryStorage();
      final controller = ConnectionController(
        transport: transport,
        storage: storage,
        discover: () async => [Uri.parse('https://192.168.1.6:1234')],
      );
      await controller.pair(
        PairEnvelopeV1(
          'home',
          Uri.parse('https://192.168.1.5:1234'),
          'AQ',
          'ticket',
        ),
      );
      transport.mismatch = true;
      await expectLater(
        controller.reconnect(),
        throwsA(isA<PlatformException>()),
      );
      expect(transport.paths.last, 'https://192.168.1.6:1234/v1/connection');
      expect(transport.paths.where((p) => p.contains('192.168.1.5')).length, 2);
      transport.mismatch = false;
      await controller.reconnect();
      expect(controller.status, ConnectionStatus.lan);
      expect(storage.saved, contains('192.168.1.6'));
    },
  );
}

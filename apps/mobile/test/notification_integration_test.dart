// ignore_for_file: deprecated_member_use
import 'dart:convert';
import 'dart:async';
import 'dart:typed_data';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/app/app.dart';
import 'package:mobile/features/connection/connection_controller.dart';
import 'package:mobile/features/connection/notify_channel.dart';
import 'package:mobile/platform/home_transport.dart';
import 'package:shared_preferences/shared_preferences.dart';
// ignore: depend_on_referenced_packages
import 'package:shared_preferences_platform_interface/shared_preferences_platform_interface.dart';

import 'connection_test.dart' show MemoryStorage, FakeTransport;

class DirectShowTransport extends FakeTransport {
  @override
  Future<HomeResponse> request(
    HomeEndpoint endpoint,
    HomeRequest request,
  ) async {
    final show = {
      'id': 1,
      'title': 'Direct show',
      'feed_enabled': true,
      'public_feed_url': '$publicOrigin/feed.xml',
      'ready_count': 0,
    };
    final body = switch (endpoint.uri.path) {
      '/v1/shows' => [show],
      '/v1/shows/1' => show,
      '/v1/shows/1/episodes' => [],
      _ => null,
    };
    if (body == null) return super.request(endpoint, request);
    return HomeResponse(200, Uint8List.fromList(utf8.encode(jsonEncode(body))));
  }
}

class RecordingFeedClient extends OfflineClient {
  RecordingFeedClient(this.requests);
  final List<Uri> requests;

  @override
  Future<HttpClientRequest> getUrl(Uri url) {
    requests.add(url);
    return super.getUrl(url);
  }
}

class StalledShowTransport extends FakeTransport {
  final started = Completer<void>();
  final release = Completer<void>();
  @override
  Future<HomeResponse> request(
    HomeEndpoint endpoint,
    HomeRequest request,
  ) async {
    if (endpoint.uri.path == '/v1/shows') {
      return HomeResponse(
        200,
        Uint8List.fromList(
          utf8.encode(
            jsonEncode([
              {
                'id': 1,
                'title': 'Show',
                'feed_enabled': true,
                'public_feed_url': 'https://old.example/feed.xml',
              },
            ]),
          ),
        ),
      );
    }
    if (endpoint.uri.path == '/v1/shows/1/episodes') {
      if (!started.isCompleted) started.complete();
      await release.future;
      return HomeResponse(200, Uint8List.fromList(utf8.encode('[]')));
    }
    return super.request(endpoint, request);
  }
}

class OfflineHttp extends HttpOverrides {
  @override
  HttpClient createHttpClient(SecurityContext? context) => OfflineClient();
}

class OfflineClient implements HttpClient {
  @override
  Future<HttpClientRequest> getUrl(Uri url) async =>
      throw const SocketException('offline');
  @override
  void close({bool force = false}) {}
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class FailRevisionStore extends InMemorySharedPreferencesStore {
  FailRevisionStore()
    : super.withData({
        'flutter.notify_rev': 4,
        'flutter.notify_enabled': true,
        'flutter.home_public_origin': 'https://old.example',
        'flutter.home_feed_origins': ['https://old.example'],
        'flutter.subscribed_feed_urls': ['https://old.example/feed.xml'],
        'flutter.public_shows': '[{"title":"Tên show","public_feed_url":"https://old.example/feed.xml"}]',
      });
  bool fail = true;
  @override
  Future<bool> setValue(String valueType, String key, Object value) async {
    if (key == 'flutter.notify_rev' && fail) return false;
    return super.setValue(valueType, key, value);
  }
}

void main() {
  testWidgets(
    'paired refresh preserves the returned direct IP when it returns to A',
    (tester) async {
      const a = 'https://192.0.2.1';
      const b = 'https://192.0.2.2';
      SharedPreferences.setMockInitialValues({});
      final transport = DirectShowTransport()..publicOrigin = a;
      final controller = ConnectionController(
        transport: transport,
        storage: MemoryStorage(),
        discover: () async => [],
      );
      await controller.pair(
        PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
      );
      transport.publicOrigin = b;
      transport.previousOrigins = [a];
      final feeds = <Uri>[];
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(
          MaterialApp(
            home: Home(
              mode: ThemeMode.system,
              onMode: (_) {},
              connection: controller,
              pollNotifications: (_, _) async => null,
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(controller.publicOrigin, b);
        await tester.tap(find.text('Quản trị'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Direct show'));
        await tester.pumpAndSettle();
        expect(find.text('Tập sẵn sàng'), findsOneWidget);

        transport.publicOrigin = a;
        transport.previousOrigins = [b];
        await tester.pageBack(); // ManageShow pops and the app refreshes without reconnecting.
        await tester.pumpAndSettle();
        expect(controller.publicOrigin, b);
        await tester.tap(find.text('Show'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Direct show'));
        await tester.pumpAndSettle();
        expect(feeds, [Uri.parse('$a/feed.xml')]);
        final prefs = await SharedPreferences.getInstance();
        expect(prefs.getInt('notify_rev'), isNull);
        expect(
          (jsonDecode(
            prefs.getString('public_shows')!,
          ) as List).single['public_feed_url'],
          '$a/feed.xml',
        );
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => RecordingFeedClient(feeds));
    },
  );
  testWidgets(
    'fallback suppresses a cached revision but allows the next activation',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      const fallback = 'https://relay.example';
      final transport = DirectShowTransport()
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
        ..publicOrigin = fallback
        ..tunnelRev = null
        ..tunnelNotifyFloor = 2;
      var cachedRev = 2;
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(
          MaterialApp(
            home: Home(
              mode: ThemeMode.system,
              onMode: (_) {},
              connection: controller,
              pollNotifications: (_, seen) async => cachedRev > seen
                  ? NotifyPayload(cachedRev, 'https://tunnel.example', 1)
                  : null,
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(controller.publicOrigin, fallback);
        expect(find.text('Địa chỉ đã đổi'), findsNothing);

        cachedRev = 3;
        final dynamic state = tester.state(find.byType(Home));
        await (state.checkNotifications() as Future<void>);
        await tester.pumpAndSettle();
        expect(controller.publicOrigin, 'https://tunnel.example');
        expect(find.text('Địa chỉ đã đổi'), findsOneWidget);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => OfflineClient());
    },
  );
  for (final reachable in [true, false]) {
    testWidgets('resume checks home before polling (reachable: $reachable)', (
      tester,
    ) async {
      SharedPreferences.setMockInitialValues({});
      const retired = 'https://retired.example';
      const fallback = 'https://relay.example';
      final transport = DirectShowTransport()
        ..publicOrigin = 'https://old.example'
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
      var cached = false;
      var polls = 0;
      int homeChecks() => transport.paths
          .where((p) => Uri.parse(p).path == '/v1/connection')
          .length;
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(
          MaterialApp(
            home: Home(
              mode: ThemeMode.system,
              onMode: (_) {},
              connection: controller,
              pollNotifications: (_, seen) async {
                polls++;
                return cached && seen < 2 ? NotifyPayload(2, retired, 1) : null;
              },
            ),
          ),
        );
        await tester.pumpAndSettle();
        final before = homeChecks();
        final previousPolls = polls;
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        cached = true;
        transport
          ..lanUnavailable = !reachable
          ..tunnelNotificationsEnabled = false
          ..tunnelRev = null
          ..tunnelNotifyFloor = 2
          ..publicOrigin = fallback;
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pumpAndSettle();
        expect(controller.publicOrigin, reachable ? fallback : retired);
        expect(homeChecks(), greaterThan(before));
        expect(polls, reachable ? previousPolls : previousPolls + 1);
        expect(
          find.text('Địa chỉ đã đổi'),
          reachable ? findsNothing : findsOneWidget,
        );
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => OfflineClient());
    });
  }
  testWidgets(
    'resume repairs followed URLs when reachable home already knows the new tunnel',
    (tester) async {
      const old = 'https://old.example';
      const next = 'https://new.example';
      SharedPreferences.setMockInitialValues({
        'subscribed_feed_urls': ['$old/feed.xml'],
      });
      final transport = DirectShowTransport()
        ..publicOrigin = old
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
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(
          MaterialApp(
            home: Home(
              mode: ThemeMode.system,
              onMode: (_) {},
              connection: controller,
              pollNotifications: (_, seen) async =>
                  transport.tunnelRev == 2 && seen < 2
                  ? NotifyPayload(2, next, 1)
                  : null,
            ),
          ),
        );
        await tester.pumpAndSettle();
        tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
        transport
          ..publicOrigin = next
          ..previousOrigins = [old]
          ..tunnelRev = 2;
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        await tester.pumpAndSettle();
        final prefs = await SharedPreferences.getInstance();
        expect(controller.publicOrigin, next);
        expect(prefs.getStringList('subscribed_feed_urls'), ['$next/feed.xml']);
        expect(prefs.getInt('notify_rev'), 2);
        expect(find.text('Địa chỉ đã đổi'), findsNothing);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => OfflineClient());
    },
  );
  testWidgets('stalled paired refresh cannot restore old show address', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({});
    final transport = StalledShowTransport()
      ..tunnelNotificationsEnabled = true
      ..publicOrigin = 'https://old.example';
    final controller = ConnectionController(
      transport: transport,
      storage: MemoryStorage(),
      discover: () async => [],
    );
    await controller.pair(
      PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
    );
    var update = false;
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(
        MaterialApp(
          home: Home(
            mode: ThemeMode.system,
            onMode: (_) {},
            connection: controller,
            pollNotifications: (_, rev) async => update && rev < 1
                ? NotifyPayload(1, 'https://new.example', 1)
                : null,
          ),
        ),
      );
      for (var i = 0; i < 10 && !transport.started.isCompleted; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(transport.started.isCompleted, isTrue);
      update = true;
      final dynamic state = tester.state(find.byType(Home));
      await (state.checkNotifications() as Future<void>);
      transport.release.complete();
      await tester.pumpAndSettle();
      expect(
        (state.shows as List).single['public_feed_url'],
        'https://new.example/feed.xml',
      );
      final prefs = await SharedPreferences.getInstance();
      expect(
        (jsonDecode(
          prefs.getString('public_shows')!,
        ) as List).single['public_feed_url'],
        'https://new.example/feed.xml',
      );
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => OfflineClient());
  });
  testWidgets('startup notification rewrites feeds and opens address screen', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({
      'notify_rev': 4,
      notifyEnabledKey: true,
      'home_public_origin': 'https://old.example',
      'home_feed_origins': ['https://old.example'],
      'subscribed_feed_urls': ['https://old.example/feed.xml'],
      'public_shows': jsonEncode([
        {
          'title': 'Tên show',
          'public_feed_url': 'https://old.example/feed.xml',
        },
      ]),
    });
    final storage = MemoryStorage();
    storage.values['notify_channel'] = jsonEncode(
      NotifyChannel(
        Uri.parse('https://ntfy.example'),
        't2p-AAECAwQFBgcICQoLDA0ODw',
        List.filled(32, 1),
      ).toJson(),
    );
    final controller = ConnectionController(
      storage: storage,
      discover: () async => [],
    );
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(
        MaterialApp(
          home: Home(
            mode: ThemeMode.system,
            onMode: (_) {},
            connection: controller,
            pollNotifications: (_, rev) async =>
                rev < 5 ? NotifyPayload(5, 'https://new.example', 1) : null,
          ),
        ),
      );
      for (var i = 0; i < 20; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getInt('notify_rev'), 5);
      expect(prefs.getString('home_public_origin'), 'https://new.example');
      expect(prefs.getStringList('subscribed_feed_urls'), [
        'https://new.example/feed.xml',
      ]);
      expect(find.text('Địa chỉ đã đổi'), findsOneWidget);
      expect(find.text('https://new.example/feed.xml'), findsWidgets);
      await tester.pumpWidget(const SizedBox());
    }, createHttpClient: (_) => OfflineClient());
  });
  testWidgets('retries journal on resume after a failed late write', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({});
    final store = FailRevisionStore();
    SharedPreferencesStorePlatform.instance = store;
    final storage = MemoryStorage();
    storage.values['notify_channel'] = jsonEncode(
      NotifyChannel(
        Uri.parse('https://ntfy.example'),
        't2p-AAECAwQFBgcICQoLDA0ODw',
        List.filled(32, 1),
      ).toJson(),
    );
    final controller = ConnectionController(
      storage: storage,
      discover: () async => [],
    );
    var polls = 0;
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(
        MaterialApp(
          home: Home(
            mode: ThemeMode.system,
            onMode: (_) {},
            connection: controller,
            pollNotifications: (_, rev) async {
              polls++;
              return rev < 5
                  ? NotifyPayload(5, 'https://new.example', 1)
                  : NotifyPayload(6, 'https://newer.example', 1);
            },
          ),
        ),
      );
      for (var i = 0; i < 20; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      final prefs = await SharedPreferences.getInstance();
      expect(prefs.getInt('notify_rev'), 4);
      expect(prefs.getString('notify_pending'), isNotNull);
      expect(prefs.getStringList('subscribed_feed_urls'), [
        'https://new.example/feed.xml',
      ]);
      store.fail = false;
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      for (var i = 0; i < 20; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(prefs.getInt('notify_rev'), 6);
      expect(prefs.getString('notify_pending'), isNull);
      expect(prefs.getString('home_public_origin'), 'https://newer.example');
      expect(find.text('Địa chỉ đã đổi'), findsOneWidget);
      expect(polls, 2);
      await tester.pumpWidget(const SizedBox());
    }, createHttpClient: (_) => OfflineClient());
  });
}

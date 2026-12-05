// ignore_for_file: deprecated_member_use
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/app/app.dart';
import 'package:mobile/features/connection/connection_controller.dart';
import 'package:mobile/features/connection/notify_channel.dart';
import 'package:mobile/platform/home_transport.dart';

import 'connection_test.dart' show MemoryStorage, FakeTransport;

// The platform fake is supplied transitively by shared_preferences.
// ignore: depend_on_referenced_packages
import 'package:shared_preferences_platform_interface/shared_preferences_platform_interface.dart';
import 'package:shared_preferences/shared_preferences.dart';

const feedUrl = 'https://podcast.example/feed.xml';
const oldUrl = 'https://old.example/feed.xml';
Completer<void>? slowFeed;
Completer<void>? slowNewFeed;
Completer<void>? slowNewHome;
const audioUrl = 'https://podcast.example/audio.mp3';
const feed =
    '<rss><channel><title>Show thật</title><description>Mô tả</description><item><title>Tập thật</title><enclosure url="$audioUrl"/></item></channel></rss>';

class FailingShowsTransport extends FakeTransport {
  @override
  Future<HomeResponse> request(
    HomeEndpoint endpoint,
    HomeRequest request,
  ) async {
    if (endpoint.uri.path == '/v1/shows') {
      return HomeResponse(500, Uint8List(0));
    }
    return super.request(endpoint, request);
  }
}

class AddressFeedClient extends FixtureClient {
  @override
  Future<HttpClientRequest> getUrl(Uri url) async =>
      FixtureRequest(feed.replaceFirst(audioUrl, '${url.origin}/audio.mp3'));
}

class FixtureClient implements HttpClient {
  @override
  Future<HttpClientRequest> getUrl(Uri url) async {
    if (url.toString() == 'https://new.example/feed.xml') {
      await slowNewHome?.future;
      return FixtureRequest(feed.replaceFirst('Show thật', 'Show mới'));
    }
    if (url.toString() == oldUrl) {
      await slowFeed?.future;
      return FixtureRequest(feed.replaceFirst('Show thật', 'Show cũ'));
    }
    if (url.toString() == feedUrl) await slowNewFeed?.future;
    if (url.toString() != feedUrl) throw const SocketException('offline');
    return FixtureRequest(feed);
  }

  @override
  void close({bool force = false}) {}
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class CountingClient extends FixtureClient {
  CountingClient(this.urls);
  final List<String> urls;
  @override
  Future<HttpClientRequest> getUrl(Uri url) {
    urls.add(url.toString());
    return super.getUrl(url);
  }
}

class FixtureRequest implements HttpClientRequest {
  FixtureRequest(this.body);
  final String body;
  @override
  bool followRedirects = true;
  @override
  Future<HttpClientResponse> close() async => FixtureResponse(body);
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class FixtureResponse extends StreamView<List<int>>
    implements HttpClientResponse {
  FixtureResponse(String body) : super(Stream.value(utf8.encode(body)));
  @override
  int get statusCode => 200;
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class FailingRewriteStore extends InMemorySharedPreferencesStore {
  FailingRewriteStore()
    : super.withData({
        'flutter.subscribed_feed_urls': [oldUrl],
      });
  bool fail = true;
  bool updateBeforeFailure = false;
  List<String> durable = [oldUrl];
  int writes = 0;
  @override
  Future<bool> setValue(String valueType, String key, Object value) async {
    if (key == 'flutter.subscribed_feed_urls') {
      writes++;
      if (fail) {
        if (updateBeforeFailure) await super.setValue(valueType, key, value);
        return false;
      }
      durable = List<String>.from(value as List);
    }
    return super.setValue(valueType, key, value);
  }
}

class DelayedRewriteStore extends InMemorySharedPreferencesStore {
  DelayedRewriteStore()
    : super.withData({
        'flutter.subscribed_feed_urls': [oldUrl],
      });
  final release = Completer<void>();
  int writes = 0;
  final failWrites = <int>{};
  @override
  Future<bool> setValue(String valueType, String key, Object value) async {
    if (key == 'flutter.subscribed_feed_urls') {
      writes++;
      if (writes == 1) {
        await super.setValue(valueType, key, value);
        await release.future;
        return true;
      }
      if (failWrites.contains(writes)) {
        await super.setValue(valueType, key, value);
        return false;
      }
    }
    return super.setValue(valueType, key, value);
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  for (final (kind, origin, expectedTitle) in [
    (
      'home',
      'https://mypod.duckdns.org',
      'Không tải được feed — kết nối lại với máy nhà để lấy địa chỉ mới',
    ),
    ('other', 'https://other.example', 'Không tải được feed'),
  ]) {
    testWidgets('shows the $kind failed-feed title', (tester) async {
      SharedPreferences.setMockInitialValues({
        'subscribed_feed_urls': ['$origin/feed.xml'],
        'home_feed_origins': ['https://mypod.duckdns.org'],
      });
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(
            const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
            (_) async => null,
          );
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        await tester.tap(find.text('Show').first);
        await tester.pumpAndSettle();
        expect(find.text(expectedTitle), findsOneWidget);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => FixtureClient());
    });
  }
  testWidgets(
    'direct pairing never enrolls, polls, or sets up notifications before tunnel opt-in',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      final transport = FakeTransport()..publicOrigin = 'https://192.0.2.1';
      final storage = MemoryStorage();
      final controller = ConnectionController(
        transport: transport,
        storage: storage,
        discover: () async => [],
      );
      var setups = 0;
      var polls = 0;
      await tester.pumpWidget(
        MaterialApp(
          home: Home(
            mode: ThemeMode.system,
            onMode: (_) {},
            connection: controller,
            setupNotifications: () async {
              setups++;
            },
            pollNotifications: (_, _) async {
              polls++;
              return null;
            },
          ),
        ),
      );
      await tester.pumpAndSettle();
      final dynamic state = tester.state(find.byType(Home));
      await controller.pair(
        PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
      );
      await controller.reconnect();
      await (state.checkNotifications() as Future<void>);
      await tester.pumpAndSettle();
      expect(controller.status, ConnectionStatus.lan);
      expect([transport.notifyHeaders.length, polls, setups], [0, 0, 0]);
      expect(storage.values['notify_channel'], isNull);
      expect(storage.values['notify_channel_background'], isNull);

      transport.tunnelNotificationsEnabled = true;
      await controller.reconnect();
      await (state.checkNotifications() as Future<void>);
      await tester.pumpAndSettle();
      expect([transport.notifyHeaders.length, polls, setups], [1, 1, 1]);
      // Disabling at home must stop polling even when secure storage still has a channel.
      transport.tunnelNotificationsEnabled = false;
      await controller.reconnect();
      await (state.checkNotifications() as Future<void>);
      await tester.pumpAndSettle();
      expect([transport.notifyHeaders.length, polls, setups], [1, 1, 1]);
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );
  testWidgets(
    'adding a live direct feed keeps its URL despite stale home history',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      const a = 'https://192.0.2.1';
      const b = 'https://192.0.2.2';
      final transport = FakeTransport()
        ..publicOrigin = b
        ..previousOrigins = [a];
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
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(controller.publicOrigin, b);
        await tester.tap(find.text('Show').first);
        await tester.pumpAndSettle();
        await tester.tap(find.text('Dán link RSS'));
        await tester.pumpAndSettle();
        await tester.enterText(find.byType(TextField), '$a/feed.xml');
        await tester.tap(find.text('Thêm show'));
        await tester.pumpAndSettle();
        expect(find.text('Show thật'), findsOneWidget);
        final prefs = await SharedPreferences.getInstance();
        expect(prefs.getInt('notify_rev'), isNull);
        expect(prefs.getStringList('subscribed_feed_urls'), ['$a/feed.xml']);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => AddressFeedClient());
    },
  );
  testWidgets(
    'adding a feed reconciles an address change observed during the fetch',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      final transport = FakeTransport()..publicOrigin = 'https://old.example';
      final controller = ConnectionController(
        transport: transport,
        storage: MemoryStorage(),
        discover: () async => [],
      );
      await controller.pair(
        PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
      );
      slowFeed = Completer<void>();
      addTearDown(() => slowFeed = null);
      final requests = <String>[];
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(
          MaterialApp(
            home: Home(
              mode: ThemeMode.system,
              onMode: (_) {},
              connection: controller,
            ),
          ),
        );
        await tester.pumpAndSettle();
        final dynamic state = tester.state(find.byType(Home));
        final adding = state.subscribe(oldUrl) as Future<void>;
        await tester.pump();
        expect(requests, [oldUrl]);
        transport
          ..previousOrigins = ['https://old.example']
          ..publicOrigin = 'https://new.example';
        await controller.reconnect();
        slowFeed!.complete();
        await adding;
        await tester.pumpAndSettle();
        final prefs = await SharedPreferences.getInstance();
        expect(prefs.getStringList('subscribed_feed_urls'), [
          'https://new.example/feed.xml',
        ]);
        expect(requests, [oldUrl, 'https://new.example/feed.xml']);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => CountingClient(requests));
    },
  );
  for (final outage in [false, true]) {
    testWidgets(
      'paired RSS fallback repairs links and playback (no-origin outage: $outage)',
      (tester) async {
        SharedPreferences.setMockInitialValues({
          if (outage) 'subscribed_feed_urls': [oldUrl],
          'public_shows': jsonEncode([
            {
              'id': 1,
              'title': 'Cached',
              'feed_enabled': true,
              'public_feed_url': oldUrl,
            },
          ]),
        });
        final transport = FailingShowsTransport()
          ..publicOrigin = 'https://old.example'
          ..tunnelRev = outage ? 1 : null
          ..tunnelNotificationsEnabled = true;
        final controller = ConnectionController(
          transport: transport,
          storage: MemoryStorage(),
          discover: () async => [],
        );
        await controller.pair(
          PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
        );
        const player = MethodChannel('tube2pod/home_transport');
        final messenger = tester.binding.defaultBinaryMessenger;
        final opened = <String>[];
        messenger.setMockMethodCallHandler(player, (call) async {
          if (call.method == 'open') {
            opened.add(call.arguments['uri'] as String);
          }
          return null;
        });
        addTearDown(() => messenger.setMockMethodCallHandler(player, null));
        var update = false;
        final newRev = outage ? 2 : 1;
        await HttpOverrides.runZoned(() async {
          await tester.pumpWidget(
            MaterialApp(
              home: Home(
                mode: ThemeMode.system,
                onMode: (_) {},
                connection: controller,
                pollNotifications: (_, rev) async => update && rev < newRev
                    ? NotifyPayload(newRev, 'https://new.example', 1)
                    : null,
              ),
            ),
          );
          await tester.pumpAndSettle();
          expect(controller.status, ConnectionStatus.lan);
          expect(find.text('Tập thật'), findsOneWidget);
          final dynamic state = tester.state(find.byType(Home));
          if (outage) {
            transport
              ..publicOrigin = null
              ..tunnelRev = null
              ..tunnelNotifyFloor = 1;
            await controller.reconnect();
            expect(controller.status, ConnectionStatus.lan);
            expect(controller.publicOrigin, isNull);
            await (state.refresh() as Future<void>);
            await tester.pumpAndSettle();
            expect(find.text('Tập thật'), findsOneWidget);
          }
          update = true;
          await (state.checkNotifications() as Future<void>);
          await tester.pumpAndSettle();
          await tester.pageBack();
          await tester.pumpAndSettle();
          await tester.tap(find.byTooltip('Phát'));
          await tester.pumpAndSettle();
          expect(opened, ['https://new.example/audio.mp3']);
          final prefs = await SharedPreferences.getInstance();
          if (outage) {
            expect(prefs.getStringList('subscribed_feed_urls'), [
              'https://new.example/feed.xml',
            ]);
            expect(
              (jsonDecode(
                prefs.getString('public_shows')!,
              ) as List).single['public_feed_url'],
              'https://new.example/feed.xml',
            );
            expect(prefs.getInt('notify_rev'), 2);
          }
          await tester.pumpWidget(const SizedBox.shrink());
        }, createHttpClient: (_) => AddressFeedClient());
      },
    );
  }
  testWidgets('address change reloads already displayed public feed', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({
      notifyEnabledKey: true,
      'home_public_origin': 'https://old.example',
      'home_feed_origins': ['https://old.example'],
      'public_shows': jsonEncode([
        {
          'id': 1,
          'title': 'Cached',
          'feed_enabled': true,
          'public_feed_url': oldUrl,
        },
      ]),
    });
    final storage = MemoryStorage();
    storage.values['notify_channel'] = jsonEncode(
      NotifyChannel(
        Uri.parse('https://ntfy.example'),
        'topic',
        List.filled(32, 1),
      ).toJson(),
    );
    final controller = ConnectionController(
      storage: storage,
      discover: () async => [],
    );
    var update = false;
    slowFeed = Completer<void>();
    addTearDown(() {
      slowFeed = null;
    });
    final urls = <String>[];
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
      await tester.pumpAndSettle();
      expect(urls, contains(oldUrl));
      update = true;
      final dynamic state = tester.state(find.byType(Home));
      await (state.checkNotifications() as Future<void>);
      await tester.pumpAndSettle();
      expect(urls, contains('https://new.example/feed.xml'));
      expect(
        (state.shows as List).single['public_feed_url'],
        'https://new.example/feed.xml',
      );
      slowFeed!.complete();
      await tester.pumpAndSettle();
      expect(
        (state.shows as List).single['public_feed_url'],
        'https://new.example/feed.xml',
      );
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => CountingClient(urls));
  });
  testWidgets(
    'direct origin change then unfollow stays removed after relaunch',
    (tester) async {
      SharedPreferences.setMockInitialValues({
        'subscribed_feed_urls': [oldUrl],
      });
      final transport = FakeTransport()..publicOrigin = 'https://old.example';
      final controller = ConnectionController(
        transport: transport,
        storage: MemoryStorage(),
        discover: () async => [],
      );
      await controller.pair(
        PairEnvelopeV1('home', Uri.parse('https://home'), 'AQ', 'ticket'),
      );
      final urls = <String>[];
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(
          MaterialApp(
            home: Home(
              mode: ThemeMode.system,
              onMode: (_) {},
              connection: controller,
            ),
          ),
        );
        await tester.pumpAndSettle();
        transport.publicOrigin = 'https://new.example';
        transport.previousOrigins = ['https://old.example'];
        await controller.reconnect();
        final dynamic state = tester.state(find.byType(Home));
        final prefs = await SharedPreferences.getInstance();
        expect(prefs.getString('home_public_origin'), 'https://new.example');
        expect(prefs.getStringList('subscribed_feed_urls'), [oldUrl]);
        await (state.showEpisodes((state.subscriptions as List).single)
            as Future<void>);
        await tester.pumpAndSettle();
        await tester.tap(find.text('Bỏ theo dõi'));
        await tester.pumpAndSettle();
        expect(prefs.getStringList('subscribed_feed_urls'), isEmpty);
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        expect(prefs.getStringList('subscribed_feed_urls'), isEmpty);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => CountingClient(urls));
    },
  );
  testWidgets('keeps the legacy subscription on relay, then rewrites to IP', (
    tester,
  ) async {
    const legacy = 'https://mypod.duckdns.org';
    const relay = 'https://relay.example';
    const ip = 'https://1.1.1.1';
    const path = '/feed/show.xml?x=1';
    SharedPreferences.setMockInitialValues({
      'subscribed_feed_urls': ['$legacy$path'],
    });
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(
      const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
      (_) async => null,
    );
    var publicOrigin = relay;
    messenger.setMockMethodCallHandler(
      const MethodChannel('tube2pod/home_transport'),
      (call) async {
        if (call.method != 'request') return null;
        final uri = Uri.parse(call.arguments['uri'] as String);
        final payload = switch (uri.path) {
          '/v1/pair' => {'server_id': 'home', 'credential': 'secret'},
          '/v1/connection' => {
            'server_id': 'home',
            'public_origin': publicOrigin,
            'previous_public_origins': publicOrigin == ip ? [legacy] : [],
          },
          '/v1/shows' => [],
          _ => throw StateError('Unexpected request: $uri'),
        };
        return {
          'status': 200,
          'body': Uint8List.fromList(utf8.encode(jsonEncode(payload))),
        };
      },
    );
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(const Tube2PodApp());
      await tester.pumpAndSettle();
      final dynamic state = tester.state(find.byType(Home));
      final connection = state.connection as ConnectionController;
      final envelope = PairEnvelopeV1(
        'home',
        Uri.parse('https://home'),
        'AQ',
        'ticket',
      );
      final prefs = await SharedPreferences.getInstance();
      Future<void> connectAndRefresh() async {
        // Pair runs the same /v1/connection check as reconnect, without mDNS.
        await connection.pair(envelope);
        await (state.refresh() as Future<void>);
        await tester.pumpAndSettle();
      }

      await connectAndRefresh();
      expect(prefs.getStringList('subscribed_feed_urls'), ['$legacy$path']);
      publicOrigin = ip;
      await connectAndRefresh();
      expect(prefs.getStringList('subscribed_feed_urls'), ['$ip$path']);
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => FixtureClient());
  });

  testWidgets(
    'unpaired user adds HTTPS RSS, plays enclosure and restores subscription',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
        (_) async => null,
      );
      MethodCall? opened;
      messenger.setMockMethodCallHandler(
        const MethodChannel('tube2pod/home_transport'),
        (call) async {
          if (call.method == 'open') {
            opened = call;
          }
          if (call.method == 'position') {
            return {'position': 0, 'duration': 1000, 'playing': true};
          }
          return null;
        },
      );
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        await tester.tap(find.text('Show').first);
        await tester.pumpAndSettle();
        await tester.tap(find.text('Dán link RSS'));
        await tester.pumpAndSettle();
        await tester.enterText(
          find.byType(TextField),
          'http://podcast.example/feed.xml',
        );
        await tester.tap(find.text('Thêm show'));
        await tester.pumpAndSettle();
        expect(find.text('Nhập link RSS HTTPS hợp lệ'), findsOneWidget);
        await tester.enterText(
          find.byType(TextField),
          'https://offline.example/feed.xml',
        );
        await tester.tap(find.text('Thêm show'));
        await tester.pumpAndSettle();
        expect(find.text('Không tải được feed RSS'), findsOneWidget);
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          isNull,
        );
        await tester.enterText(find.byType(TextField), feedUrl);
        await tester.tap(find.text('Thêm show'));
        await tester.pumpAndSettle();
        expect(find.text('Show thật'), findsOneWidget);
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          [feedUrl],
        );
        await tester.tap(find.text('Dán link RSS'));
        await tester.pumpAndSettle();
        await tester.enterText(find.byType(TextField), feedUrl);
        await tester.tap(find.text('Thêm show'));
        await tester.pumpAndSettle();
        expect(find.text('Show đã được thêm'), findsOneWidget);
        await tester.tap(find.text('Hủy'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Show thật'));
        await tester.pumpAndSettle();
        expect(find.text('Tập thật'), findsOneWidget);
        await tester.tap(find.byTooltip('Phát').first);
        await tester.pump();
        expect((opened!.arguments as Map)['uri'], audioUrl);
        expect((opened!.arguments as Map)['serverKey'], isNull);
        expect((opened!.arguments as Map)['headers'], isEmpty);
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        await tester.tap(find.text('Show').first);
        await tester.pumpAndSettle();
        expect(find.text('Show thật'), findsOneWidget);
        await tester.tap(find.text('Show thật'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Bỏ theo dõi'));
        await tester.pumpAndSettle();
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          isEmpty,
        );
      }, createHttpClient: (_) => FixtureClient());
    },
  );
  testWidgets('adding while saved feed loads keeps both subscriptions', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({
      'subscribed_feed_urls': [oldUrl],
    });
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(
      const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
      (_) async => null,
    );
    messenger.setMockMethodCallHandler(
      const MethodChannel('tube2pod/home_transport'),
      (_) async => null,
    );
    slowFeed = Completer<void>();
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(const Tube2PodApp());
      await tester.pumpAndSettle();
      await tester.tap(find.text('Show').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Dán link RSS'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), feedUrl);
      await tester.tap(find.text('Thêm show'));
      await tester.pumpAndSettle();
      expect(find.text('Show thật'), findsOneWidget);
      slowFeed!.complete();
      await tester.pumpAndSettle();
      expect(find.text('Show cũ'), findsOneWidget);
      expect(find.text('Show thật'), findsOneWidget);
      expect(
        (await SharedPreferences.getInstance()).getStringList(
          'subscribed_feed_urls',
        ),
        [oldUrl, feedUrl],
      );
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => FixtureClient());
    slowFeed = null;
  });
  testWidgets(
    'adding during refresh keeps rewritten and new feed without stalling paired shows',
    (tester) async {
      SharedPreferences.setMockInitialValues({
        'subscribed_feed_urls': [oldUrl],
      });
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
        (_) async => null,
      );
      var showsRequested = false;
      messenger.setMockMethodCallHandler(
        const MethodChannel('tube2pod/home_transport'),
        (call) async {
          if (call.method == 'request') {
            showsRequested = true;
            return {
              'status': 200,
              'body': Uint8List.fromList(utf8.encode('[]')),
            };
          }
          return null;
        },
      );
      slowNewFeed = Completer<void>();
      slowNewHome = Completer<void>();
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        await tester.tap(find.text('Show').first);
        await tester.pumpAndSettle();
        expect(find.text('Show cũ'), findsOneWidget);
        final dynamic state = tester.state(find.byType(Home));
        expect(
          (state.subscriptionEpisodes as List).where(
            (e) => e['show_id'] == oldUrl,
          ),
          isNotEmpty,
        );
        final dynamic c = state.connection;
        c.status = ConnectionStatus.lan;
        c.serverId = 'home';
        c.serverKey = 'AQ';
        c.credential = 'secret';
        c.currentUri = Uri.parse('https://home');
        c.previousOrigins = ['https://old.example'];
        c.publicOrigin = 'https://new.example';
        final add = state.subscribe(feedUrl) as Future<void>;
        await tester.pump();
        final refresh = state.refresh() as Future<void>;
        await tester.pump();
        await tester.pump();
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          ['https://new.example/feed.xml'],
        );
        expect(showsRequested, isTrue);
        slowNewFeed!.complete();
        await tester.pump();
        await tester.pump();
        await add;
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          ['https://new.example/feed.xml', feedUrl],
        );
        slowNewHome!.complete();
        await tester.pumpAndSettle();
        expect(find.text('Show cũ'), findsNothing);
        expect(find.text('Show mới'), findsOneWidget);
        expect(
          (state.subscriptionEpisodes as List).where(
            (e) => e['show_id'] == oldUrl,
          ),
          isEmpty,
        );
        expect(
          (state.subscriptionEpisodes as List).where(
            (e) => e['show_id'] == 'https://new.example/feed.xml',
          ),
          isNotEmpty,
        );
        await refresh;
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => FixtureClient());
      slowNewFeed = null;
      slowNewHome = null;
    },
  );

  testWidgets('failed rewrite is not reported and remains retryable', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({});
    final store = FailingRewriteStore();
    SharedPreferencesStorePlatform.instance = store;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(
      const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
      (_) async => null,
    );
    messenger.setMockMethodCallHandler(
      const MethodChannel('tube2pod/home_transport'),
      (call) async {
        if (call.method == 'request') {
          return {'status': 200, 'body': Uint8List.fromList(utf8.encode('[]'))};
        }
        return null;
      },
    );
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(const Tube2PodApp());
      await tester.pumpAndSettle();
      final dynamic state = tester.state(find.byType(Home));
      final dynamic c = state.connection;
      c.status = ConnectionStatus.lan;
      c.serverId = 'home';
      c.serverKey = 'AQ';
      c.credential = 'secret';
      c.currentUri = Uri.parse('https://home');
      c.previousOrigins = ['https://old.example'];
      c.publicOrigin = 'https://new.example';
      await state.refresh();
      await tester.pump();
      expect(
        (await SharedPreferences.getInstance()).getStringList(
          'subscribed_feed_urls',
        ),
        [oldUrl],
      );
      expect(
        find.text('Địa chỉ máy nhà đã đổi; đã cập nhật 1 show'),
        findsNothing,
      );
      store.fail = false;
      await state.refresh();
      await tester.pump();
      expect(
        (await SharedPreferences.getInstance()).getStringList(
          'subscribed_feed_urls',
        ),
        ['https://new.example/feed.xml'],
      );
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => FixtureClient());
  });

  testWidgets(
    'retry persists rewrite when failed write already updated readable memory',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      final store = FailingRewriteStore()..updateBeforeFailure = true;
      SharedPreferencesStorePlatform.instance = store;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
        (_) async => null,
      );
      messenger.setMockMethodCallHandler(
        const MethodChannel('tube2pod/home_transport'),
        (call) async {
          if (call.method == 'request') {
            return {
              'status': 200,
              'body': Uint8List.fromList(utf8.encode('[]')),
            };
          }
          return null;
        },
      );
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        final dynamic state = tester.state(find.byType(Home));
        final dynamic c = state.connection;
        c.status = ConnectionStatus.lan;
        c.serverId = 'home';
        c.serverKey = 'AQ';
        c.credential = 'secret';
        c.currentUri = Uri.parse('https://home');
        c.previousOrigins = ['https://old.example'];
        c.publicOrigin = 'https://new.example';
        await state.refresh();
        await tester.pump();
        expect(store.durable, [oldUrl]);
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          ['https://new.example/feed.xml'],
        );
        expect(
          find.text('Địa chỉ máy nhà đã đổi; đã cập nhật 1 show'),
          findsNothing,
        );
        store.fail = false;
        await state.refresh();
        await tester.pump();
        expect(store.writes, 2);
        expect(store.durable, ['https://new.example/feed.xml']);
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => FixtureClient());
    },
  );

  testWidgets('overlapping refreshes persist and announce one rewrite once', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({});
    final store = DelayedRewriteStore();
    SharedPreferencesStorePlatform.instance = store;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(
      const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
      (_) async => null,
    );
    messenger.setMockMethodCallHandler(
      const MethodChannel('tube2pod/home_transport'),
      (call) async {
        if (call.method == 'request') {
          return {'status': 200, 'body': Uint8List.fromList(utf8.encode('[]'))};
        }
        return null;
      },
    );
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(const Tube2PodApp());
      await tester.pumpAndSettle();
      final dynamic state = tester.state(find.byType(Home));
      final dynamic c = state.connection;
      c.status = ConnectionStatus.lan;
      c.serverId = 'home';
      c.serverKey = 'AQ';
      c.credential = 'secret';
      c.currentUri = Uri.parse('https://home');
      c.previousOrigins = ['https://old.example'];
      c.publicOrigin = 'https://new.example';
      final first = state.refresh() as Future<void>;
      await tester.pump();
      final second = state.refresh() as Future<void>;
      await tester.pump();
      final beforeRelease = store.writes;
      store.release.complete();
      await tester.pumpAndSettle();
      await first;
      await second;
      expect(beforeRelease, 1);
      expect(store.writes, 1);
      expect(state.subscriptionVersion, 1);
      expect(
        find.text('Địa chỉ máy nhà đã đổi; đã cập nhật 0 show'),
        findsNothing,
      );
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => FixtureClient());
  });

  testWidgets(
    'a later failed rewrite remains pending after an earlier success',
    (tester) async {
      SharedPreferences.setMockInitialValues({});
      final store = DelayedRewriteStore()..failWrites.add(2);
      SharedPreferencesStorePlatform.instance = store;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
        (_) async => null,
      );
      messenger.setMockMethodCallHandler(
        const MethodChannel('tube2pod/home_transport'),
        (call) async {
          if (call.method == 'request') {
            return {
              'status': 200,
              'body': Uint8List.fromList(utf8.encode('[]')),
            };
          }
          return null;
        },
      );
      await HttpOverrides.runZoned(() async {
        await tester.pumpWidget(const Tube2PodApp());
        await tester.pumpAndSettle();
        final dynamic state = tester.state(find.byType(Home));
        final dynamic c = state.connection;
        c.status = ConnectionStatus.lan;
        c.serverId = 'home';
        c.serverKey = 'AQ';
        c.credential = 'secret';
        c.currentUri = Uri.parse('https://home');
        c.previousOrigins = ['https://old.example'];
        c.publicOrigin = 'https://new.example';
        final first = state.refresh() as Future<void>;
        await tester.pump();
        c.previousOrigins = ['https://old.example', 'https://new.example'];
        c.publicOrigin = 'https://next.example';
        final second = state.refresh() as Future<void>;
        await tester.pump();
        store.release.complete();
        await tester.pumpAndSettle();
        await first;
        await second;
        expect(store.writes, 2);
        expect(state.pendingRewriteCount, 1);
        expect(state.subscriptionVersion, 1);
        await state.refresh();
        await tester.pumpAndSettle();
        expect(store.writes, 3);
        expect(state.pendingRewriteCount, 0);
        expect(state.subscriptionVersion, 2);
        expect(
          (await SharedPreferences.getInstance()).getStringList(
            'subscribed_feed_urls',
          ),
          ['https://next.example/feed.xml'],
        );
        await tester.pumpWidget(const SizedBox.shrink());
      }, createHttpClient: (_) => FixtureClient());
    },
  );

  testWidgets('a stalled feed reports failure and does not save a URL', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({});
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(
      const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'),
      (_) async => null,
    );
    messenger.setMockMethodCallHandler(
      const MethodChannel('tube2pod/home_transport'),
      (_) async => null,
    );
    slowFeed = Completer<void>();
    await HttpOverrides.runZoned(() async {
      await tester.pumpWidget(const Tube2PodApp());
      await tester.pumpAndSettle();
      await tester.tap(find.text('Show').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Dán link RSS'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), oldUrl);
      await tester.tap(find.text('Thêm show'));
      await tester.pump();
      await tester.pump(const Duration(seconds: 11));
      await tester.pumpAndSettle();
      expect(find.text('Không tải được feed RSS'), findsOneWidget);
      expect(
        (await SharedPreferences.getInstance()).getStringList(
          'subscribed_feed_urls',
        ),
        isNull,
      );
      slowFeed!.complete();
      await tester.pumpWidget(const SizedBox.shrink());
    }, createHttpClient: (_) => FixtureClient());
    slowFeed = null;
  });
}

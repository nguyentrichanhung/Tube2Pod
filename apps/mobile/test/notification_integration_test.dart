// ignore_for_file: deprecated_member_use
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/app/app.dart';
import 'package:mobile/features/connection/connection_controller.dart';
import 'package:mobile/features/connection/notify_channel.dart';
import 'package:shared_preferences/shared_preferences.dart';
// ignore: depend_on_referenced_packages
import 'package:shared_preferences_platform_interface/shared_preferences_platform_interface.dart';

import 'connection_test.dart' show MemoryStorage;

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
  testWidgets('startup notification rewrites feeds and opens address screen', (
    tester,
  ) async {
    SharedPreferences.setMockInitialValues({
      'notify_rev': 4,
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

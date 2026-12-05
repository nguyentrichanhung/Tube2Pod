import 'dart:convert';
import 'dart:io';

import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:workmanager/workmanager.dart';

import 'background_check.dart';
import 'notify_channel.dart';

const taskName = 'com.tube2pod.mobile.addressCheck';
const settings = InitializationSettings(
  android: AndroidInitializationSettings('@mipmap/ic_launcher'),
  iOS: DarwinInitializationSettings(
    requestAlertPermission: false,
    requestBadgePermission: false,
    requestSoundPermission: false,
  ),
);

@pragma('vm:entry-point')
void callbackDispatcher() {
  Workmanager().executeTask((task, inputData) async {
    try {
      final prefs = await SharedPreferences.getInstance();
      await prefs.reload();
      if (prefs.getBool(notifyEnabledKey) != true) return true;
      const storage = FlutterSecureStorage();
      final saved = await storage.read(
        key: backgroundChannelKey,
        iOptions: backgroundChannelOptions,
      );
      if (saved == null) return true;
      final channel = NotifyChannel.fromJson(
        jsonDecode(saved) as Map<String, dynamic>,
      );
      final notifications = FlutterLocalNotificationsPlugin();
      await notifications.initialize(settings: settings);
      await backgroundCheck(
        channel,
        prefs,
        () => notifications.show(
          id: 0,
          title: 'Tube2Pod',
          body: 'Địa chỉ Tube2Pod đã đổi. Mở app để theo dõi lại feed.',
          notificationDetails: const NotificationDetails(
            android: AndroidNotificationDetails(
              'address_changes',
              'Thay đổi địa chỉ',
            ),
            iOS: DarwinNotificationDetails(),
          ),
        ),
        isCurrent: () async =>
            await storage.read(
              key: backgroundChannelKey,
              iOptions: backgroundChannelOptions,
            ) ==
            saved,
      );
      return true;
    } catch (_) {
      return false;
    }
  });
}

Future<void> setupBackgroundChecks() async {
  if (!Platform.isAndroid && !Platform.isIOS) return;
  final notifications = FlutterLocalNotificationsPlugin();
  await notifications.initialize(settings: settings);
  if (Platform.isAndroid) {
    await notifications
        .resolvePlatformSpecificImplementation<
          AndroidFlutterLocalNotificationsPlugin
        >()
        ?.requestNotificationsPermission();
  } else {
    await notifications
        .resolvePlatformSpecificImplementation<
          IOSFlutterLocalNotificationsPlugin
        >()
        ?.requestPermissions(alert: true, badge: true, sound: true);
  }
  await Workmanager().initialize(callbackDispatcher);
  await Workmanager().registerPeriodicTask(
    taskName,
    taskName,
    frequency: const Duration(hours: 6),
    constraints: Constraints(networkType: NetworkType.connected),
  );
}

import 'package:shared_preferences/shared_preferences.dart';

import 'notify_channel.dart';

Future<bool> backgroundCheck(
  NotifyChannel channel,
  SharedPreferences prefs,
  Future<void> Function() notify,
) async {
  await prefs.reload();
  final notified = prefs.getInt('notify_notified_rev') ?? 0;
  final applied = prefs.getInt('notify_rev') ?? 0;
  final seen = notified > applied ? notified : applied;
  final payload = await latestPayload(channel, seen);
  if (payload == null || payload.rev <= seen) return false;
  await notify();
  if (!await prefs.setInt('notify_notified_rev', payload.rev)) {
    throw StateError('Không lưu được phiên bản thông báo');
  }
  return true;
}

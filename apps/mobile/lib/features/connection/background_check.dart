import 'dart:convert';

import 'package:cryptography/cryptography.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'notify_channel.dart';

Future<bool> backgroundCheck(
  NotifyChannel channel,
  SharedPreferences prefs,
  Future<void> Function() notify, {
  Future<bool> Function()? isCurrent,
}) async {
  await prefs.reload();
  if (prefs.getBool(notifyEnabledKey) != true) return false;
  final fingerprint = await Sha256().hash(
    utf8.encode(jsonEncode(channel.toJson())),
  );
  final key = 'notify_notified_rev_${base64Url.encode(fingerprint.bytes)}';
  final notified = prefs.getInt(key) ?? 0;
  final applied = prefs.getInt('notify_rev') ?? 0;
  final seen = notified > applied ? notified : applied;
  final payload = await latestPayload(channel, seen);
  if (payload == null || payload.rev <= seen) return false;
  if (isCurrent != null && !await isCurrent()) return false;
  await prefs.reload();
  if (prefs.getBool(notifyEnabledKey) != true ||
      payload.rev <= (prefs.getInt('notify_rev') ?? 0)) {
    return false;
  }
  await notify();
  if (!await prefs.setInt(key, payload.rev)) {
    throw StateError('Không lưu được phiên bản thông báo');
  }
  return true;
}

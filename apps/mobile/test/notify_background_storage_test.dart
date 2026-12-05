import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/connection/notify_channel.dart';

import 'connection_test.dart' show MemoryStorage;

class RecordingStorage extends MemoryStorage {
  AppleOptions? options;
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
    if (key == 'notify_channel_background') options = iOptions;
    await super.write(key: key, value: value, iOptions: iOptions);
  }
}

void main() {
  test(
    'existing channel migrates to a device-only after-first-unlock copy',
    () async {
      final storage = RecordingStorage();
      storage.values['notify_channel'] = 'existing';
      storage.values['home'] = 'credential';
      await syncBackgroundChannel(storage, 'existing');
      expect(storage.values['notify_channel_background'], 'existing');
      expect(
        storage.options?.accessibility,
        KeychainAccessibility.first_unlock_this_device,
      );
      expect(storage.values['notify_channel'], 'existing');
      expect(storage.values['home'], 'credential');
    },
  );
}

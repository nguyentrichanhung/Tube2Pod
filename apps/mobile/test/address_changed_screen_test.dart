// ignore_for_file: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/listen/address_changed_screen.dart';

void main() {
  testWidgets('shows updated feeds, copies link and explains the three steps', (
    tester,
  ) async {
    String? copied;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(SystemChannels.platform, (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = (call.arguments as Map)['text'] as String;
          }
          return null;
        });
    await tester.pumpWidget(
      const MaterialApp(
        home: AddressChangedScreen(
          shows: [
            AddressChangedShow('Một show', 'https://new.example/feed.xml'),
          ],
        ),
      ),
    );
    expect(find.text('Địa chỉ đã đổi'), findsOneWidget);
    expect(find.text('Một show'), findsOneWidget);
    expect(find.text('https://new.example/feed.xml'), findsOneWidget);
    expect(
      find.text(
        'Mở Apple Podcasts → Thư viện → … → Theo dõi chương trình bằng URL',
      ),
      findsOneWidget,
    );
    expect(find.text('Dán link'), findsOneWidget);
    expect(find.text('Bỏ theo dõi show cũ'), findsOneWidget);
    expect(find.text('Mở trong Apple Podcasts'), findsNothing);
    await tester.tap(find.text('Sao chép link feed'));
    expect(copied, 'https://new.example/feed.xml');
  });
}

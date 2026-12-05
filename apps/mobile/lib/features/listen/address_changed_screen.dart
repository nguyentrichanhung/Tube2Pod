// ignore_for_file: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

class AddressChangedShow {
  const AddressChangedShow(this.title, this.url);
  final String title;
  final String url;
}

class AddressChangedScreen extends StatelessWidget {
  const AddressChangedScreen({super.key, required this.shows});
  final List<AddressChangedShow> shows;

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('Địa chỉ đã đổi')),
    body: ListView(
      padding: const EdgeInsets.all(20),
      children: [
        for (final show in shows) ...[
          Text(show.title),
          SelectableText(show.url),
          TextButton(
            onPressed: () => Clipboard.setData(ClipboardData(text: show.url)),
            child: const Text('Sao chép link feed'),
          ),
        ],
        const Text(
          'Mở Apple Podcasts → Thư viện → … → Theo dõi chương trình bằng URL',
        ),
        const Text('Dán link'),
        const Text('Bỏ theo dõi show cũ'),
      ],
    ),
  );
}

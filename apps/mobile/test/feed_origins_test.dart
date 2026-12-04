import 'package:flutter_test/flutter_test.dart';
import 'package:mobile/features/listen/feed_origins.dart';

void main() {
test('rewrites only home origins and keeps path, query and order', () {
  final r = rewriteFeedOrigins(
    ['https://1.1.1.1/feed/a.xml?x=1', 'https://other.example/f', 'https://mypod.duckdns.org/feed/b.xml'],
    ['https://1.1.1.1', 'https://mypod.duckdns.org'], 'https://9.9.9.9');
  expect(r.urls, ['https://9.9.9.9/feed/a.xml?x=1', 'https://other.example/f', 'https://9.9.9.9/feed/b.xml']);
  expect(r.changed, 2);
});
test('drops duplicates created by the rewrite', () {
  final r = rewriteFeedOrigins(['https://9.9.9.9/feed/a.xml', 'https://1.1.1.1/feed/a.xml'], ['https://1.1.1.1'], 'https://9.9.9.9');
  expect(r.urls, ['https://9.9.9.9/feed/a.xml']);
  expect(r.changed, 1);
});
test('drops default-port rewrite collisions in either order', () {
  const followed = 'https://9.9.9.9:443/feed/a.xml';
  const old = 'https://1.1.1.1/feed/a.xml';
  const destination = 'https://9.9.9.9/feed/a.xml';
  const other = ['https://other.example:443/f', 'https://other.example/f'];
  for (final (input, first) in [
    ([followed, old], followed),
    ([old, followed], destination),
  ]) {
    final r = rewriteFeedOrigins([...input, ...other], ['https://1.1.1.1'], 'https://9.9.9.9');
    expect(r.urls, [first, ...other]);
    expect(r.changed, 1);
  }
});
test('does nothing without a current origin', () {
  final r = rewriteFeedOrigins(['https://1.1.1.1/f'], ['https://1.1.1.1'], null);
  expect(r.urls, ['https://1.1.1.1/f']);
  expect(r.changed, 0);
});
test('leaves unrelated duplicates alone', () {
  final r = rewriteFeedOrigins(['https://other.example/f', 'https://other.example/f'], ['https://1.1.1.1'], 'https://9.9.9.9');
  expect(r.urls, ['https://other.example/f', 'https://other.example/f']);
  expect(r.changed, 0);
});
test('matches normalized origins and preserves the raw suffix', () {
  final r = rewriteFeedOrigins(
    ['https://1.1.1.1:443/feed/%61.xml?x=%2f#part',
     'https://1.1.1.1:444/feed/a.xml',
     'https://MyPod.DuckDNS.org:443/feed/b.xml'],
    ['https://1.1.1.1', 'https://mypod.duckdns.org'],
    'https://9.9.9.9');
  expect(r.urls, ['https://9.9.9.9/feed/%61.xml?x=%2f#part',
    'https://1.1.1.1:444/feed/a.xml', 'https://9.9.9.9/feed/b.xml']);
  expect(r.changed, 2);
});
test('preserves a backslash path boundary when rewriting', () {
  final r = rewriteFeedOrigins(
    [r'https://1.1.1.1\feed/a.xml?x=1'],
    ['https://1.1.1.1'], 'https://9.9.9.9');
  expect(r.urls, [r'https://9.9.9.9\feed/a.xml?x=1']);
  expect(r.changed, 1);
});
}

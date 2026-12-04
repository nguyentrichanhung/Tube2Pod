({List<String> urls, int changed}) rewriteFeedOrigins(
  List<String> urls,
  List<String> previous,
  String? current,
) {
  if (current == null || current.isEmpty) return (urls: urls, changed: 0);

  final result = <String>[];
  final seen = <String>{};
  final rewrittenUrls = <String>{};
  var changed = 0;
  for (final url in urls) {
    var rewritten = url;
    final uri = Uri.tryParse(url);
    if (uri != null && uri.hasAuthority && uri.userInfo.isEmpty) {
      for (final origin in previous) {
        final old = Uri.tryParse(origin);
        if (origin != current && old != null && old.hasAuthority &&
            old.userInfo.isEmpty && uri.scheme == old.scheme &&
            uri.host == old.host && uri.port == old.port) {
          final authorityEnd = url.indexOf(RegExp(r'[\\/?#]'), url.indexOf('//') + 2);
          final suffix = authorityEnd == -1 ? '' : url.substring(authorityEnd);
          rewritten = '$current$suffix';
          changed++;
          break;
        }
      }
    }
    final key = Uri.tryParse(rewritten)?.toString() ?? rewritten;
    if (rewritten != url) {
      if (seen.add(key)) {
        result.add(rewritten);
        rewrittenUrls.add(key);
      }
    } else if (!rewrittenUrls.contains(key)) {
      result.add(rewritten);
      seen.add(key);
    }
  }
  return (urls: result, changed: changed);
}

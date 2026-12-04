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
        if (origin != current && url.startsWith(origin)) {
          final suffix = url.substring(origin.length);
          if (suffix.isEmpty || '/?#'.contains(suffix[0])) {
            rewritten = '$current$suffix';
            changed++;
            break;
          }
        }
      }
    }
    if (rewritten != url) {
      if (seen.add(rewritten)) {
        result.add(rewritten);
        rewrittenUrls.add(rewritten);
      }
    } else if (!rewrittenUrls.contains(rewritten)) {
      result.add(rewritten);
      seen.add(rewritten);
    }
  }
  return (urls: result, changed: changed);
}

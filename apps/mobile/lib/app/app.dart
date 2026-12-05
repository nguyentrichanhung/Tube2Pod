// ignore_for_file: deprecated_member_use
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../features/connection/connection_controller.dart';
import '../features/connection/background_worker.dart';
import '../features/connection/notify_channel.dart';
import '../features/listen/address_changed_screen.dart';
import '../platform/home_transport.dart';
import '../features/admin/admin_screen.dart';
import '../features/listen/listen_screen.dart';
import '../features/listen/feed_origins.dart';
import '../features/listen/public_feed.dart';
import '../features/shows/shows_screen.dart';
import '../features/connection/connection_screen.dart';

class Tube2PodApp extends StatefulWidget {
  const Tube2PodApp({super.key});
  @override
  State<Tube2PodApp> createState() => _Tube2PodAppState();
}

class _Tube2PodAppState extends State<Tube2PodApp> {
  ThemeMode mode = ThemeMode.system;
  @override
  void initState() {
    super.initState();
    SharedPreferences.getInstance().then((p) {
      if (mounted) {
        setState(
          () =>
              mode = ThemeMode.values.byName(p.getString('theme') ?? 'system'),
        );
      }
    });
  }

  void setMode(ThemeMode value) {
    setState(() => mode = value);
    SharedPreferences.getInstance().then(
      (p) => p.setString('theme', value.name),
    );
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
    title: 'Tube2Pod',
    themeMode: mode,
    theme: ThemeData(
      colorScheme: ColorScheme.fromSeed(seedColor: const Color(0xffd46948)),
      useMaterial3: true,
    ),
    darkTheme: ThemeData(
      colorScheme: ColorScheme.fromSeed(
        seedColor: const Color(0xffd46948),
        brightness: Brightness.dark,
      ),
      useMaterial3: true,
    ),
    home: Home(mode: mode, onMode: setMode),
  );
}

class Home extends StatefulWidget {
  const Home({
    super.key,
    required this.mode,
    required this.onMode,
    this.connection,
    this.pollNotifications,
    this.setupNotifications,
  });
  final Future<void> Function()? setupNotifications;
  final ConnectionController? connection;
  final Future<NotifyPayload?> Function(NotifyChannel, int)? pollNotifications;
  final ThemeMode mode;
  final ValueChanged<ThemeMode> onMode;
  @override
  State<Home> createState() => _HomeState();
}

class _HomeState extends State<Home> with WidgetsBindingObserver {
  late final connection = widget.connection ?? ConnectionController();
  final player = HomePlayer();
  int tab = 0;
  List<dynamic> shows = [];
  List<Map<String, dynamic>> episodes = [];
  List<Map<String, dynamic>> subscriptions = [];
  List<Map<String, dynamic>> subscriptionEpisodes = [];
  int subscriptionVersion = 0;
  int publicLoadVersion = 0;
  bool usingPublicFeeds = false;
  int pendingRewriteCount = 0;
  Future<void> rewriteTail = Future.value();
  List<Map<String, dynamic>> get visibleSubscriptions => subscriptions
      .where(
        (subscription) => !shows.any(
          (show) => show['public_feed_url'] == subscription['public_feed_url'],
        ),
      )
      .toList();
  List<Map<String, dynamic>> get visibleSubscriptionEpisodes =>
      subscriptionEpisodes
          .where(
            (episode) => visibleSubscriptions.any(
              (show) => show['id'] == episode['show_id'],
            ),
          )
          .toList();
  Map<String, dynamic>? selected;
  bool playing = false;
  double position = 0, duration = 0;
  Timer? timer;
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    connection.addListener(changed);
    loadSubscriptions();
    connection.reconnect().then((_) => refresh()).catchError((Object e) {
      message(e);
      loadPublic();
    });
    // Share the connection queue so an authenticated home answer wins over cached frames.
    unawaited(checkNotifications());
    timer = Timer.periodic(const Duration(seconds: 1), (_) async {
      if (!playing) return;
      try {
        final p = await player.position();
        if (mounted && p != null) {
          setState(() {
            position = ((p['position'] as num?) ?? 0).toDouble();
            duration = ((p['duration'] as num?) ?? 0).toDouble();
            playing = p['playing'] == true;
          });
        }
      } catch (_) {}
    });
  }

  bool backgroundStarted = false;
  void changed() {
    if (!backgroundStarted &&
        connection.notificationsEnabled &&
        (connection.status == ConnectionStatus.lan ||
            connection.status == ConnectionStatus.remote)) {
      backgroundStarted = true;
      unawaited(
        (widget.setupNotifications ?? setupBackgroundChecks)().catchError((
          Object _,
        ) {
          backgroundStarted = false;
        }),
      );
    }
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    timer?.cancel();
    player.close();
    connection.removeListener(changed);
    connection.dispose();
    super.dispose();
  }

  bool pollingNotifications = false;
  int notificationResumeVersion = 0;
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) {
      notificationResumeVersion++;
      unawaited(checkNotifications(checkHome: true));
    }
  }

  Future<void> checkNotifications({bool checkHome = false}) async {
    if (pollingNotifications) return;
    pollingNotifications = true;
    final version = notificationResumeVersion;
    var hadPending = false;
    var applied = false;
    try {
      if (checkHome) {
        final prefs = await SharedPreferences.getInstance();
        if (prefs.getBool(notifyEnabledKey) != true || !mounted) return;
        final previousOrigin = prefs.getString('home_public_origin');
        // A transport failure leaves the last authenticated opt-in in place.
        await connection.reconnect();
        if (connection.status == ConnectionStatus.revoked || !mounted) return;
        final currentOrigin = connection.publicOrigin;
        if (currentOrigin != null &&
            currentOrigin != previousOrigin &&
            (connection.status == ConnectionStatus.lan ||
                connection.status == ConnectionStatus.remote)) {
          // The home response may have fenced the notification for this new URL.
          unawaited(refresh().catchError((Object error) => message(error)));
        }
      }
      final changed = await connection.synchronize(() async {
        final prefs = await SharedPreferences.getInstance();
        if (prefs.getBool(notifyEnabledKey) != true) return null;
        var pending = prefs.getString('notify_pending');
        if (pending != null) {
          final pendingRev =
              (jsonDecode(pending) as Map<String, dynamic>)['rev'] as int;
          if (pendingRev <= (prefs.getInt('notify_rev') ?? 0)) {
            await prefs.remove('notify_pending');
            pending = null;
          } else {
            hadPending = true;
          }
        }
        if (pending == null) {
          final saved = await connection.storage.read(key: 'notify_channel');
          if (saved == null) return null;
          try {
            await syncBackgroundChannel(connection.storage, saved);
          } catch (_) {
            // Foreground updates must still work if background migration fails.
          }
          final channel = NotifyChannel.fromJson(
            jsonDecode(saved) as Map<String, dynamic>,
          );
          final rev = prefs.getInt('notify_rev') ?? 0;
          final payload =
              await (widget.pollNotifications?.call(channel, rev) ??
                  latestPayload(channel, rev));
          if (version != notificationResumeVersion ||
              payload == null ||
              payload.rev <= rev) {
            return null;
          }
          pending = jsonEncode({
            'old_origins': {
              ?prefs.getString('home_public_origin'),
              ...?prefs.getStringList('home_feed_origins'),
            }.toList(),
            'origin': payload.origin,
            'rev': payload.rev,
          });
          if (!await prefs.setString('notify_pending', pending)) {
            await prefs.reload();
            throw StateError('Không lưu được thay đổi');
          }
        }
        final data = jsonDecode(pending) as Map<String, dynamic>;
        // A journal from an older app stored only one origin.
        final oldOrigins =
            (data['old_origins'] as List?)?.cast<String>() ??
            [?(data['old'] as String?)];
        final origin = data['origin'] as String;
        final rev = data['rev'] as int;
        final previous = rewriteTail;
        final done = Completer<void>();
        rewriteTail = done.future;
        try {
          await previous;
          if (version != notificationResumeVersion) return null;
          final cached =
              jsonDecode(prefs.getString('public_shows') ?? '[]') as List;
          final changedShows = <AddressChangedShow>[];
          for (final show in cached) {
            if (show is! Map || show['public_feed_url'] is! String) continue;
            final feed = show['public_feed_url'] as String;
            final result = rewriteFeedOrigins([feed], oldOrigins, origin);
            if (result.changed > 0 ||
                (Uri.tryParse(feed)?.hasAuthority == true &&
                    Uri.parse(feed).origin == origin)) {
              show['public_feed_url'] = result.urls.single;
              changedShows.add(
                AddressChangedShow(
                  show['title']?.toString() ?? '',
                  result.urls.single,
                ),
              );
            }
          }
          final oldUrls = prefs.getStringList('subscribed_feed_urls') ?? [];
          final result = rewriteFeedOrigins(oldUrls, oldOrigins, origin);
          for (final feed in oldUrls) {
            final updated = rewriteFeedOrigins([feed], oldOrigins, origin);
            final uri = Uri.tryParse(feed);
            if (updated.changed == 0 &&
                !(uri?.hasAuthority == true && uri!.origin == origin)) {
              continue;
            }
            final url = updated.urls.single;
            if (changedShows.any((show) => show.url == url)) continue;
            final matches = subscriptions.where(
              (show) => show['public_feed_url'] == feed,
            );
            final title = matches.isEmpty
                ? ''
                : matches.first['title']?.toString() ?? '';
            changedShows.add(AddressChangedShow(title, url));
          }
          if (!await prefs.setStringList('subscribed_feed_urls', result.urls)) {
            throw StateError('Không lưu được link feed');
          }
          if (!await prefs.setString('public_shows', jsonEncode(cached))) {
            throw StateError('Không lưu được show');
          }
          if (!await prefs.setStringList(
            'home_feed_origins',
            {
              origin,
              ...oldOrigins,
              ...?prefs.getStringList('home_feed_origins'),
            }.toList(),
          )) {
            throw StateError('Không lưu được địa chỉ feed');
          }
          if (!await prefs.setString('home_public_origin', origin)) {
            throw StateError('Không lưu được địa chỉ');
          }
          if (!await prefs.setInt('notify_rev', rev)) {
            throw StateError('Không lưu được phiên bản');
          }
          if (!await prefs.remove('notify_pending')) {
            throw StateError('Không xoá được thay đổi');
          }
          connection.previousOrigins = {
            ...oldOrigins,
            ...connection.previousOrigins,
          }.toList();
          connection.publicOrigin = origin;
          publicLoadVersion++;
          if (mounted) {
            setState(() {
              for (final show in shows) {
                if (show is Map && show['public_feed_url'] is String) {
                  show['public_feed_url'] = rewriteFeedOrigins(
                    [show['public_feed_url'] as String],
                    oldOrigins,
                    origin,
                  ).urls.single;
                }
              }
            });
          }
          if (usingPublicFeeds ||
              (connection.status != ConnectionStatus.lan &&
                  connection.status != ConnectionStatus.remote)) {
            unawaited(
              loadPublic().catchError((Object error) {
                message(error);
              }),
            );
          }
          subscriptionVersion++;
          unawaited(
            loadSubscriptions().catchError((Object error) {
              message(error);
            }),
          );
          return changedShows;
        } catch (_) {
          await prefs.reload();
          rethrow;
        } finally {
          done.complete();
        }
      });
      applied = changed != null;
      if (changed != null && mounted) {
        unawaited(
          Navigator.push(
            context,
            MaterialPageRoute<void>(
              builder: (_) => AddressChangedScreen(shows: changed),
            ),
          ),
        );
      }
    } catch (_) {
      // Retry the persisted update on the next foreground transition.
    } finally {
      pollingNotifications = false;
      if (mounted && version != notificationResumeVersion) {
        unawaited(checkNotifications(checkHome: true));
      } else if (mounted && hadPending && applied) {
        unawaited(checkNotifications());
      }
    }
  }

  Future<void> refresh() async {
    if (connection.status != ConnectionStatus.lan &&
        connection.status != ConnectionStatus.remote) {
      await loadPublic();
      return;
    }
    try {
      final prefs = await SharedPreferences.getInstance();
      await rewriteSubscriptions(prefs);
      final addressAtRequest = (
        connection.publicOrigin,
        prefs.getInt('notify_rev'),
      );
      final result = await connection.request('/v1/shows') as List;
      final all = <Map<String, dynamic>>[];
      for (final show in result) {
        final items = await connection.request(
          '/v1/shows/${show['id']}/episodes?status=published',
        ) as List;
        for (final item in items) {
          all.add({
            ...Map<String, dynamic>.from(item as Map),
            'show_title': show['title'],
          });
        }
      }
      await withRewriteLock(() async {
        // A fresh /v1/shows response outranks the pre-request home snapshot.
        if (addressAtRequest !=
            (connection.publicOrigin, prefs.getInt('notify_rev'))) {
          for (final show in result) {
            final feed = show['public_feed_url'];
            if (feed is String) {
              show['public_feed_url'] = rewriteFeedOrigins(
                [feed],
                connection.previousOrigins,
                connection.publicOrigin,
              ).urls.single;
            }
          }
        }
        final publicShows = result
            .where(
              (s) =>
                  s['feed_enabled'] == true &&
                  Uri.tryParse(s['public_feed_url']?.toString() ?? '')
                          ?.scheme ==
                      'https',
            )
            .map(
              (s) => {
                'id': s['id'],
                'title': s['title'],
                'description': s['description'],
                'feed_enabled': true,
                'public_feed_url': s['public_feed_url'],
              },
            )
            .toList();
        await prefs.setString('public_shows', jsonEncode(publicShows));
        if (mounted) {
          usingPublicFeeds = false;
          publicLoadVersion++;
          setState(() {
            shows = result;
            episodes = all;
          });
        }
      });
    } catch (e) {
      message(e);
      await loadPublic();
    }
  }

  Future<T> withRewriteLock<T>(Future<T> Function() action) async {
    final previous = rewriteTail;
    final done = Completer<void>();
    rewriteTail = done.future;
    try {
      await previous;
      return await action();
    } finally {
      done.complete();
    }
  }

  Future<void> rewriteSubscriptions(SharedPreferences prefs) async {
    final previous = rewriteTail;
    final complete = Completer<void>();
    rewriteTail = complete.future;
    try {
      await previous;
      final rewritten = rewriteFeedOrigins(
        prefs.getStringList('subscribed_feed_urls') ?? [],
        connection.previousOrigins,
        connection.publicOrigin,
      );
      if (rewritten.changed > 0) pendingRewriteCount = rewritten.changed;
      if (pendingRewriteCount > 0) {
        try {
          if (!await prefs.setStringList(
            'subscribed_feed_urls',
            rewritten.urls,
          )) {
            throw StateError('Không lưu được địa chỉ feed mới');
          }
          subscriptionVersion++;
          final changed = pendingRewriteCount;
          pendingRewriteCount = 0;
          message('Địa chỉ máy nhà đã đổi; đã cập nhật $changed show');
          unawaited(
            loadSubscriptions().catchError((Object error) {
              message(error);
            }),
          );
        } catch (error) {
          await prefs.reload();
          message(error);
        }
      }
    } finally {
      complete.complete();
    }
  }

  Future<void> loadPublic() async {
    usingPublicFeeds = true;
    final version = ++publicLoadVersion;
    final prefs = await SharedPreferences.getInstance();
    final cached = jsonDecode(prefs.getString('public_shows') ?? '[]') as List;
    final all = <Map<String, dynamic>>[];
    for (final show in cached) {
      try {
        all.addAll(await readFeed(show['public_feed_url'] as String, show));
      } catch (_) {}
    }
    if (mounted && version == publicLoadVersion) {
      setState(() {
        shows = cached;
        episodes = all;
      });
    }
  }

  Future<void> loadSubscriptions() async {
    final version = subscriptionVersion;
    final prefs = await SharedPreferences.getInstance();
    final urls = prefs.getStringList('subscribed_feed_urls') ?? [];
    final homeOrigins = prefs.getStringList('home_feed_origins') ?? [];
    final found = <Map<String, dynamic>>[];
    final all = <Map<String, dynamic>>[];
    for (final url in urls) {
      final show = <String, dynamic>{
        'id': url,
        'title': '',
        'feed_enabled': true,
        'public_feed_url': url,
      };
      try {
        all.addAll(await readFeed(url, show));
      } catch (_) {
        final uri = Uri.tryParse(url);
        show['title'] =
            uri != null && uri.hasAuthority && homeOrigins.contains(uri.origin)
            ? 'Không tải được feed — kết nối lại với máy nhà để lấy địa chỉ mới'
            : 'Không tải được feed';
      }
      found.add(show);
    }
    if (mounted) {
      setState(() {
        if (version == subscriptionVersion) {
          subscriptions = found;
          subscriptionEpisodes = all;
        } else {
          final current = prefs.getStringList('subscribed_feed_urls') ?? [];
          subscriptions.removeWhere((show) => !current.contains(show['id']));
          subscriptionEpisodes.removeWhere(
            (episode) => !current.contains(episode['show_id']),
          );
          for (final show in found) {
            if (current.contains(show['id']) &&
                !subscriptions.any((s) => s['id'] == show['id'])) {
              subscriptions.add(show);
              subscriptionEpisodes.addAll(
                all.where((e) => e['show_id'] == show['id']),
              );
            }
          }
        }
      });
    }
  }

  Future<void> subscribe(String url) async {
    final uri = Uri.tryParse(url);
    if (uri == null ||
        uri.scheme != 'https' ||
        uri.host.isEmpty ||
        uri.userInfo.isNotEmpty) {
      throw const FormatException('Nhập link RSS HTTPS hợp lệ');
    }
    final prefs = await SharedPreferences.getInstance();
    final urls = prefs.getStringList('subscribed_feed_urls') ?? [];
    if (urls.contains(url)) {
      throw const FormatException('Show đã được thêm');
    }
    final show = <String, dynamic>{
      'id': url,
      'title': '',
      'feed_enabled': true,
      'public_feed_url': url,
    };
    final originAtFetch = connection.publicOrigin;
    final items = await readFeed(url, show);
    var effectiveUrl = url;
    await withRewriteLock(() async {
      // Keep the URL we actually fetched unless we saw the home address change.
      final currentOrigin = connection.publicOrigin;
      if (currentOrigin != originAtFetch) {
        effectiveUrl = rewriteFeedOrigins(
          [url],
          connection.previousOrigins,
          currentOrigin,
        ).urls.single;
      }
      final current = prefs.getStringList('subscribed_feed_urls') ?? [];
      if (current.contains(effectiveUrl)) {
        throw const FormatException('Show đã được thêm');
      }
      if (!await prefs.setStringList('subscribed_feed_urls', [
        ...current,
        effectiveUrl,
      ])) {
        await prefs.reload();
        throw StateError('Không lưu được link feed');
      }
      subscriptionVersion++;
    });
    if (effectiveUrl != url) {
      unawaited(
        loadSubscriptions().catchError((Object error) => message(error)),
      );
      return;
    }
    if (mounted) {
      setState(() {
        subscriptions.add(show);
        subscriptionEpisodes.addAll(items);
      });
    }
  }

  void message(Object e) {
    if (mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.toString())));
    }
  }

  Future<void> play(Map<String, dynamic> ep) async {
    try {
      if (selected == ep) {
        if (playing) {
          await player.pause();
        } else {
          await player.play();
        }
        setState(() => playing = !playing);
        return;
      }
      final enclosure = ep['enclosure'] as String?;
      await player.open(
        enclosure != null
            ? HomeMediaSource.enclosure(Uri.parse(enclosure))
            : HomeMediaSource.paired(
                connection.endpoint(ep['media_path'] as String),
                headers: connection.headers,
              ),
      );
      setState(() {
        selected = ep;
        playing = true;
        position = 0;
        duration = 0;
      });
    } catch (e) {
      message(e);
    }
  }

  Future<void> scan() async {
    final raw = await Navigator.push<String>(
      context,
      MaterialPageRoute(builder: (_) => const Scanner()),
    );
    if (raw == null) return;
    try {
      await connection.pair(PairEnvelopeV1.parse(raw));
      await refresh();
      unawaited(checkNotifications());
    } catch (e) {
      message(e);
    }
  }

  Future<List<Map<String, dynamic>>> readFeed(String url, dynamic show) async {
    final uri = Uri.parse(url);
    if (uri.scheme != 'https') throw const FormatException('Feed cần HTTPS');
    final client = HttpClient();
    try {
      return await (() async {
        final request = await client.getUrl(uri);
        request.followRedirects = false;
        final response = await request.close();
        if (response.statusCode != 200) {
          throw StateError('HTTP ${response.statusCode}');
        }
        try {
          return parsePublicFeed(
            await utf8.decoder.bind(response).join(),
            show,
          );
        } on FormatException {
          throw const FormatException('Feed RSS không hợp lệ');
        }
      })().timeout(const Duration(seconds: 10));
    } finally {
      client.close(force: true);
    }
  }

  Widget episodeRow(Map<String, dynamic> ep) => ListenEpisodeRow(
    episode: ep,
    playing: selected == ep && playing,
    onPlay: () => play(ep),
  );
  @override
  Widget build(BuildContext context) {
    final online =
        connection.status == ConnectionStatus.lan ||
        connection.status == ConnectionStatus.remote;
    final status = switch (connection.status) {
      ConnectionStatus.lan => 'Trong mạng nhà',
      ConnectionStatus.remote => 'Từ xa',
      ConnectionStatus.revoked => 'Đã thu hồi',
      ConnectionStatus.disconnected => 'Kết nối',
    };
    return Scaffold(
      appBar: AppBar(
        title: const Text('Tube2Pod'),
        actions: [
          TextButton(
            onPressed: () => setState(() => tab = 3),
            child: Text(status),
          ),
          PopupMenuButton<ThemeMode>(
            tooltip: 'Giao diện',
            initialValue: widget.mode,
            onSelected: widget.onMode,
            itemBuilder: (_) => const [
              PopupMenuItem(
                value: ThemeMode.system,
                child: Text('Theo hệ thống'),
              ),
              PopupMenuItem(value: ThemeMode.light, child: Text('Sáng')),
              PopupMenuItem(value: ThemeMode.dark, child: Text('Tối')),
            ],
          ),
        ],
        bottom: PreferredSize(
          preferredSize: const Size.fromHeight(48),
          child: Row(
            children: [
              for (final (i, label) in ['Nghe', 'Show', 'Quản trị'].indexed)
                Expanded(
                  child: TextButton(
                    onPressed: () => setState(() => tab = i),
                    child: Text(
                      label,
                      style: TextStyle(
                        fontWeight: tab == i
                            ? FontWeight.bold
                            : FontWeight.normal,
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
      body: Column(
        children: [
          Expanded(
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                if (tab == 0) ...[
                  Text(
                    'Nghe podcast',
                    style: Theme.of(context).textTheme.headlineMedium,
                  ),
                  if (episodes.isEmpty && visibleSubscriptionEpisodes.isEmpty)
                    const Text('Chưa có tập được phát hành'),
                  ...episodes.map(episodeRow),
                  ...visibleSubscriptionEpisodes.map(episodeRow),
                ],
                if (tab == 1) ...[
                  Text(
                    'Show',
                    style: Theme.of(context).textTheme.headlineMedium,
                  ),
                  const Text('Theo dõi các show'),
                  Align(
                    alignment: Alignment.centerRight,
                    child: FilledButton(
                      onPressed: () => showDialog<void>(
                        context: context,
                        builder: (_) => AddRssDialog(subscribe: subscribe),
                      ),
                      child: const Text('Dán link RSS'),
                    ),
                  ),
                  ShowsGrid(
                    shows: [...shows, ...visibleSubscriptions],
                    cover: cover,
                    onOpen: showEpisodes,
                  ),
                ],
                if (tab == 2) ...[
                  Text(
                    'Quản trị',
                    style: Theme.of(context).textTheme.headlineMedium,
                  ),
                  if (!online)
                    TextButton(
                      onPressed: () => setState(() => tab = 3),
                      child: const Text('Mở Kết nối'),
                    )
                  else ...[
                    Align(
                      alignment: Alignment.centerRight,
                      child: FilledButton(
                        onPressed: () => editShow(null),
                        child: const Text('Tạo show'),
                      ),
                    ),
                    for (final show in shows)
                      ListTile(
                        leading: cover(show),
                        title: Text(show['title'].toString()),
                        subtitle: Text(
                          '${show['ready_count']} tập sẵn sàng · RSS ${show['feed_enabled'] == true ? 'đã bật' : 'đang tắt'}',
                        ),
                        onTap: () => manageShow(show),
                      ),
                  ],
                ],
                if (tab == 3) ...[
                  Text(
                    'Kết nối',
                    style: Theme.of(context).textTheme.headlineMedium,
                  ),
                  const Text('Ghép app với Tube2Pod trên máy chủ tại nhà'),
                  Card(
                    child: Padding(
                      padding: const EdgeInsets.all(16),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(status),
                          const Text(
                            'Mở Kết nối trên website máy chủ rồi tạo mã dùng một lần.',
                          ),
                          FilledButton(
                            onPressed: scan,
                            child: const Text('Quét QR'),
                          ),
                          TextButton(
                            onPressed: () async {
                              try {
                                await connection.reconnect();
                                await refresh();
                                unawaited(checkNotifications());
                              } catch (e) {
                                message(e);
                              }
                            },
                            child: const Text('Thử kết nối lại'),
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
          if (selected != null)
            Column(
              children: [
                Slider(
                  value: position.clamp(0, duration > 0 ? duration : 1),
                  max: duration > 0 ? duration : 1,
                  onChanged: (v) => setState(() => position = v),
                  onChangeEnd: (v) =>
                      player.seek(Duration(milliseconds: v.round())),
                ),
                ListTile(
                  leading: selectedCover(),
                  title: Text(selected!['title']?.toString() ?? ''),
                  subtitle: Text(selected!['show_title']?.toString() ?? ''),
                  onTap: openPlayer,
                  trailing: IconButton(
                    onPressed: () => play(selected!),
                    icon: Icon(
                      playing ? Icons.pause_circle : Icons.play_circle,
                    ),
                  ),
                ),
              ],
            ),
        ],
      ),
    );
  }

  Widget cover(dynamic show) => show['public_cover'] != null
      ? Image.network(
          show['public_cover'] as String,
          width: 64,
          height: 64,
          fit: BoxFit.cover,
          errorBuilder: (_, _, _) => const Icon(Icons.album),
        )
      : show['cover_path'] == null || connection.currentUri == null
      ? const SizedBox(
          width: 64,
          height: 64,
          child: Icon(Icons.album, size: 48),
        )
      : FutureBuilder<HomeResponse>(
          future: connection.transport.request(
            connection.endpoint(show['cover_path'] as String),
            HomeRequest(headers: connection.headers),
          ),
          builder: (_, snapshot) =>
              snapshot.hasData && snapshot.data!.status == 200
              ? Image.memory(
                  snapshot.data!.body,
                  width: 64,
                  height: 64,
                  fit: BoxFit.cover,
                )
              : const SizedBox(width: 64, height: 64, child: Icon(Icons.album)),
        );
  Widget selectedCover() {
    final show = [
      ...shows,
      ...subscriptions,
    ].where((s) => s['id'] == selected?['show_id']).firstOrNull;
    return show == null ? const Icon(Icons.album) : cover(show);
  }

  void openPlayer() {
    final episode = selected!;
    Navigator.push(
      context,
      MaterialPageRoute(
        builder: (_) => PlayerScreen(
          episode: episode,
          player: player,
          cover: selectedCover(),
          toggle: () => play(episode),
        ),
      ),
    );
  }

  Future<void> showEpisodes(dynamic show) async {
    var items = [
      ...episodes,
      ...subscriptionEpisodes,
    ].where((e) => e['show_id'] == show['id']).toList();
    if (show['feed_enabled'] == true && show['public_feed_url'] != null) {
      try {
        items = await readFeed(show['public_feed_url'] as String, show);
      } catch (_) {}
    }
    final prefs = await SharedPreferences.getInstance();
    final key = '${connection.serverId}:${show['id']}';
    final subscriptionUrl = show['id'] == show['public_feed_url']
        ? show['public_feed_url'] as String
        : null;
    var following =
        subscriptionUrl != null ||
        (prefs.getStringList('following') ?? []).contains(key);
    if (!mounted) return;
    Navigator.push(
      context,
      MaterialPageRoute(
        builder: (_) => StatefulBuilder(
          builder: (context, update) => Scaffold(
            appBar: AppBar(title: Text(show['title'].toString())),
            body: ListView(
              children: [
                Text(show['description']?.toString() ?? ''),
                TextButton(
                  onPressed: () async {
                    if (subscriptionUrl != null) {
                      if (following) {
                        var effectiveUrl = subscriptionUrl;
                        await withRewriteLock(() async {
                          effectiveUrl = rewriteFeedOrigins(
                            [subscriptionUrl],
                            prefs.getStringList('home_feed_origins') ?? [],
                            prefs.getString('home_public_origin'),
                          ).urls.single;
                          final urls =
                              prefs.getStringList('subscribed_feed_urls') ?? [];
                          final origins =
                              prefs.getStringList('home_feed_origins') ?? [];
                          final origin = prefs.getString('home_public_origin');
                          urls.removeWhere(
                            (url) =>
                                rewriteFeedOrigins(
                                  [url],
                                  origins,
                                  origin,
                                ).urls.single ==
                                effectiveUrl,
                          );
                          if (!await prefs.setStringList(
                            'subscribed_feed_urls',
                            urls,
                          )) {
                            await prefs.reload();
                            throw StateError('Không lưu được link feed');
                          }
                          subscriptionVersion++;
                        });
                        if (mounted) {
                          setState(() {
                            subscriptions.removeWhere(
                              (s) =>
                                  rewriteFeedOrigins(
                                    [s['id'] as String],
                                    prefs.getStringList('home_feed_origins') ??
                                        [],
                                    prefs.getString('home_public_origin'),
                                  ).urls.single ==
                                  effectiveUrl,
                            );
                            subscriptionEpisodes.removeWhere(
                              (e) =>
                                  rewriteFeedOrigins(
                                    [e['show_id'] as String],
                                    prefs.getStringList('home_feed_origins') ??
                                        [],
                                    prefs.getString('home_public_origin'),
                                  ).urls.single ==
                                  effectiveUrl,
                            );
                          });
                        }
                      } else {
                        try {
                          await subscribe(subscriptionUrl);
                        } catch (e) {
                          message(e);
                          return;
                        }
                      }
                    } else {
                      final followed = prefs.getStringList('following') ?? [];
                      if (following) {
                        followed.remove(key);
                      } else {
                        followed.add(key);
                      }
                      await prefs.setStringList('following', followed);
                    }
                    if (context.mounted) update(() => following = !following);
                  },
                  child: Text(following ? 'Bỏ theo dõi' : 'Theo dõi'),
                ),
                ...items.map(episodeRow),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Future<void> manageShow(dynamic show) async {
    await Navigator.push(
      context,
      MaterialPageRoute(
        builder: (_) => ManageShow(
          show: Map<String, dynamic>.from(show as Map),
          connection: connection,
          edit: editShow,
        ),
      ),
    );
    await refresh();
  }

  Future<void> editShow(dynamic show) async {
    await Navigator.push(
      context,
      MaterialPageRoute(
        builder: (_) => ShowEditor(show: show, connection: connection),
      ),
    );
    await refresh();
  }
}

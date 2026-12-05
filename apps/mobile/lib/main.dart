// ignore_for_file: deprecated_member_use
import 'package:flutter/material.dart';

import 'app/app.dart';
import 'features/connection/background_worker.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  setupBackgroundChecks().catchError((Object _) {});
  runApp(const Tube2PodApp());
}

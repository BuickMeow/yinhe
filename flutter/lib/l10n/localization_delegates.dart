import 'package:flutter/widgets.dart';
import 'package:material_ui/material_ui.dart'
    show GlobalMaterialLocalizations;

import 'app_localizations.dart';

/// 应用使用的本地化委托列表。
///
/// Flutter 3.50+ 的 gen-l10n 在检测到 `material_ui` 依赖时会生成同样的列表；
/// 旧版生成器仍输出 `flutter_localizations` 的 Material 委托，与 material_ui
/// 组件的 `MaterialLocalizations` 类型不匹配，因此这里显式声明一份，保证
/// 生成文件被旧版工具改写后应用与测试仍能正常工作。
const List<LocalizationsDelegate<dynamic>> appLocalizationsDelegates = [
  AppLocalizations.delegate,
  ...GlobalMaterialLocalizations.delegates,
];

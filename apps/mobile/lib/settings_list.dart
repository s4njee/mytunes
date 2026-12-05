import 'package:flutter/widgets.dart';

import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';
import 'wheel_item_semantics.dart';
import 'wheel_list.dart';

/// Wheel-friendly settings rows using the Equalizer status typography.
class SettingsList extends StatelessWidget {
  const SettingsList({
    super.key,
    required this.rows,
    required this.selection,
    required this.onSelect,
    required this.onActivate,
    this.isEnabled,
    this.uppercaseValue = true,
  });

  final List<(String, String?)> rows;
  final int selection;
  final ValueChanged<int> onSelect;
  final ValueChanged<int> onActivate;
  final bool Function(int)? isEnabled;
  final bool uppercaseValue;

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    return WheelList(
      count: rows.length,
      selection: selection,
      rowHeight: 48,
      topPadding: 6,
      itemBuilder: (context, index) {
        final (label, value) = rows[index];
        final selected = selection == index;
        final enabled = isEnabled?.call(index) ?? true;
        return WheelItemSemantics(
          label: value == null ? label : '$label, $value',
          number: index + 1,
          total: rows.length,
          selected: selected,
          enabled: enabled,
          onSelect: () => onSelect(index),
          onActivate: () => onActivate(index),
          child: Row(
            spacing: MtSpace.rowGap,
            children: [
              Expanded(
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: MtType.statusLabel.copyWith(
                    color: selected ? colors.accent : colors.textLabel,
                  ),
                ),
              ),
              if (value != null)
                Flexible(
                  child: Text(
                    uppercaseValue ? value.toUpperCase() : value,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    textAlign: TextAlign.end,
                    style: MtType.timecode.copyWith(
                      color: selected ? colors.accent : colors.textCount,
                      fontWeight: FontWeight.w500,
                      letterSpacing: uppercaseValue ? 1.2 : 0,
                    ),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}

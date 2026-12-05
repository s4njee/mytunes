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
  });

  final List<(String, String?)> rows;
  final int selection;
  final ValueChanged<int> onSelect;
  final ValueChanged<int> onActivate;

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
        return WheelItemSemantics(
          label: value == null ? label : '$label, $value',
          number: index + 1,
          total: rows.length,
          selected: selected,
          enabled: true,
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
                Text(
                  value.toUpperCase(),
                  style: MtType.timecode.copyWith(
                    color: selected ? colors.accent : colors.textCount,
                    fontWeight: FontWeight.w500,
                    letterSpacing: 1.2,
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}

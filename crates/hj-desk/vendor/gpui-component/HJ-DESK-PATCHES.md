# Local changes to gpui-component

Upstream: `gpui-component` **1.0.0** from crates.io, copied unchanged from the registry source
(`~/.cargo/registry/src/index.crates.io-*/gpui-component-1.0.0`). `crates/hj-desk/Cargo.toml` points
`[patch.crates-io]` here. Every local change is listed below and marked `hj-desk patch` in the code.
When upgrading, copy the new release and re-apply each entry, or drop it if upstream fixed it.

Dropped on 1.0.0 upgrade (absorbed upstream): S94 `theme/mono_font.rs`, S94 `theme/system_font.rs`, S118 `diff/mod.rs` `render_notice` (replaced by upstream `Diff::notice`), S131 `select.rs` `SelectState::display_title`, and the `highlight_first` half of S131 `list/list.rs`.

| Slice | File | Function | What | Why |
| --- | --- | --- | --- | --- |
| S11 / F3 | `src/spinner.rs` | `Spinner::render` | Cap animation wakes at 15 fps (12 per 0.8 s turn) with `with_max_fps`; retain easing and reduced motion. | Loading buttons invalidate the Desk. With Detail open during a 15 s pre-commit hook, median Desk renders fell from 775 to 201 and app CPU time from 6.38 s to 3.16 s (five alternating release demo runs per side, offscreen, on-demand frame delivery capped at 60 Hz). |
| S97 / R90 | `src/sizing.rs` | `input_text_size`, `button_text_size`, `table_cell_size` | Named sizes share a 10 / 11 / 12 / 13 px type scale at the 16 px base rem (`rems(n / 16.)`). | Keep control typography compact while scaling uniformly with window rem zoom. |
| S97 | `src/menu/menu_item.rs`, `src/menu/popup_menu.rs` | `MenuItemElement::render`, `PopupMenu::new`, `render_item`, `render_key_binding`, `PopupMenu::render`, `item_icon` | 22 px rows, 11 px labels, 10 px shortcut and section styles, 14 px icon/check, 12 px chevron, 1 px separators, scrolling capped by viewport minus 16 px. | Apply the same compact scale to popup and context menu rows, including custom items. |
| S97 | `src/tooltip.rs` | `Tooltip::render` | 11 px text with a 12 px line box, 8 × 4 px padding, a 1 px border, and maximum width 280 px; shortcuts at 10 px. | Keep tooltip type on the Desk scale and wrap long labels. |
| S86 | `src/notification.rs` | `Notification::render`, `NotificationList::render` | Bottom-center notifications fade in place, snap stack reflow, and clip at the bottom margin before the first measurement. Other anchors keep the kit motion. | Keep the notification clear of bottom chrome during both entry and exit. |
| S81 | `src/command/state.rs` | `heading_row` | Palette group headers use a 24 px row with 10 px semibold text, vertically centered; muted color and side padding stay unchanged. | S81 design review, round 1: match the palette section-label scale in `.interface-design/system.md`. |
| S72 | `src/menu/popup_menu.rs` | `render_item` (`ElementItem`) | Gives the custom item wrapper `min_w_0`, like the standard item wrapper. | The wrapper must shrink within the menu's maximum width for custom branch labels to ellipsize instead of clipping. |
| S142 | `src/menu/popup_menu.rs` | `render_item` (`ElementItem`) | Preserve the natural height of custom items in a scrollable popup. | Two-line Agent rows scroll without a folder path overlapping the next Agent's name. |
| S118 | `src/diff/state.rs` | `top_file`, `set_files_anchored` | Report the file at the top of the viewport and restore its source line or file header after replacing the document. | Keep the selected file in sync with the diff viewport and avoid jumping to the beginning during refresh. |
| S118 | `src/diff/state.rs` | `replace_file`, `project_file_rows`, `source_rows` | Project and splice one file's rows, and store each source-row map relative to its file header. | Lazy reads keep other files' selection, measurements and prepared emphasis instead of resetting the entire document. |
| S118 | `src/diff/state.rs` | `scroll_to_line`, `scroll_to_line_at` | Anchor by row index and use the code-row height for clearance before those rows have been measured. | Enter reveals the selected line below the pinned header at one third of the File Viewer without resetting list measurements. |
| S149 | `src/diff/mod.rs` | `Diff::bordered`, `file_header_bar`, `annotation_elements` | Keep the outer frame by default; Changes can opt out. Give adjacent file headers and annotations one stroke at each shared boundary, and omit the pinned header's top stroke. | Split handles and Desk chrome already frame the embedded Diff. Internal separators stay visible without stacking. |
| S131 | `src/list/list.rs` | `ListState::search` | Record the dispatched `last_query` before awaiting the search task. | Prevent duplicate or stale query dedup races when typing rapidly. |

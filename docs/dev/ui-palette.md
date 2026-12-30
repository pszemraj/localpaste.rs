# LocalPaste Desktop Palette

The desktop uses a dark palette on every system theme. See the [theme setup](../../crates/localpaste_gui/src/app/style.rs).

| Token | Hex | Notes |
| --- | --- | --- |
| `COLOR_BG_PRIMARY` | `#0D1117` | Window background |
| `COLOR_BG_SECONDARY` | `#161B22` | Panels, status bar |
| `COLOR_BG_TERTIARY` | `#212629` | Editor frames, inputs, list-row hover |
| `COLOR_TEXT_PRIMARY` | `#C9D1D9` | Body text |
| `COLOR_TEXT_SECONDARY` | `#8B949E` | Secondary text |
| `COLOR_TEXT_MUTED` | `#6E7681` | Labels, metadata, input placeholders |
| `COLOR_ACCENT_TEXT` | `#D0843A` | Accent text and links |
| `COLOR_ACCENT_SURFACE` | `#B86724` | Filled controls |
| `COLOR_ACCENT_SURFACE_HOVER` | `#C37431` | Hovered toolbar controls |
| `COLOR_MODAL_CHROME` | `#8A522A` | Topmost floating title bar |
| `COLOR_SELECTION_STROKE` | `#3B82F6` | Selection outline |
| `COLOR_SELECTION_FILL_RGBA` | `#3B82F655` | Selection fill in RGBA order |
| `COLOR_BORDER` | `#30363D` | Divider strokes, sidebar-row hover |
| `COLOR_DIFF_REMOVED_BG` | `#301B1E` | Removed diff rows (`#F85149` at 15% over `COLOR_BG_PRIMARY`) |
| `COLOR_DIFF_ADDED_BG` | `#12261E` | Added diff rows (`#2EA043` at 15% over `COLOR_BG_PRIMARY`) |

The theme pins ordinary widget text to `COLOR_TEXT_PRIMARY` through egui's text-color override, which also captures plain-string placeholders. Text inputs therefore set placeholders with `MutedHintExt::muted_hint`, which renders them as weak text in `COLOR_TEXT_MUTED`. [`clippy.toml`](../../clippy.toml) rejects raw `TextEdit::hint_text` calls.

Command palette, paste picker, Diff, and History rows use the tertiary hover fill. Sidebar rows rest on that fill and use the border color on hover. Sidebar titles use primary text. Language labels use secondary text and switch to primary on selection. Selected rows keep the blue selection fill under the pointer.

## Editor font

The native editor uses [0xProto Regular NL](../../assets/fonts/0xProto/0xProto-Regular-NL.ttf) with the egui monospace fonts as fallbacks. The editor and interface also include [Noto Emoji](https://github.com/google/fonts/tree/main/ofl/notoemoji) for monochrome emoji. When available, system fonts add glyphs for Chinese, Japanese, Korean, Thai, Devanagari, Arabic and Hebrew. Script shaping, emoji sequences and bidirectional layout still depend on the renderer. If the style is missing, row geometry uses the resolved monospace font. See the licenses for [0xProto](../../assets/fonts/0xProto/LICENSE) and [Noto Emoji](../../assets/fonts/NotoEmoji/OFL.txt).

# План рефакторинга `aera`

> Аудит кодовой базы (~95,406 LOC Rust, 6 крейтов) с поэтапным планом снижения связности, распила монолитов и устранения дублирования без остановки разработки.

---

## 1. Диагностика: где главная боль

### Топ монолитов × частота изменений (последние 80 коммитов)

| Файл | LOC | Коммитов | Главная проблема |
| --- | ---: | ---: | --- |
| [`src/app.rs`](../../src/app.rs) | 9 028 | 39 | God Object (`AeraApp`, 78 полей), 12+ подсистем + 1 500 LOC тестов |
| [`crates/aera-agent-chat/src/chat_view.rs`](../../crates/aera-agent-chat/src/chat_view.rs) | 5 998 | 36 | God Object (`ChatView`, 88 полей), 11 подсистем, `impl` размазан по 4 файлам |
| [`crates/aera-agent-chat/src/blocks_ui.rs`](../../crates/aera-agent-chat/src/blocks_ui.rs) | 2 620 | 31 | Смешаны подсветка синтаксиса, рендер блоков, composer и `MultiBuffer`-билдеры |
| [`crates/aera-multibuffer/src/element.rs`](../../crates/aera-multibuffer/src/element.rs) | 2 767 | 17 | Метод `Element::paint` на **1 500 строк**, 8 inline-замыканий мыши/скролла |
| [`crates/aera-agent-chat/src/ui_tests.rs`](../../crates/aera-agent-chat/src/ui_tests.rs) | 5 652 | 17 | 39 гигантских `#[gpui::test]` в одном файле без общего test harness |
| [`crates/aera-multibuffer/src/view.rs`](../../crates/aera-multibuffer/src/view.rs) | 4 688 | 16 | Редактирование, навигация, inline quotes, search bar и 1 663 LOC тестов |
| [`crates/aera-agent-chat/src/text_input.rs`](../../crates/aera-agent-chat/src/text_input.rs) | 2 629 | 16 | Редактор текста смешан с математикой/зумом картинок чата; используется как общий виджет во всём `src/` |
| [`crates/aera-agent-chat/src/model.rs`](../../crates/aera-agent-chat/src/model.rs) | 3 701 | 15 | 27-польный `ChatBlockItem`, ACP-редьюсер, парсер диффов, снапшоты, `acp_mock` и синхронный `fs::read_to_string` |
| [`crates/aera-agent-chat/src/agent_panel/mod.rs`](../../crates/aera-agent-chat/src/agent_panel/mod.rs) | 3 020 | 15 | `render_saved_sessions` на 498 LOC + 691 LOC inline-тестов; рядом `store.rs` (1 716 LOC, 5 доменов) |
| [`crates/aera-terminal/src/block_element.rs`](../../crates/aera-terminal/src/block_element.rs) | 2 974 | 6 | Почти клон `multibuffer/element.rs`; `paint()` на **1 140 строк** |
| [`crates/aera-markdown-preview/src/view.rs`](../../crates/aera-markdown-preview/src/view.rs) | 2 805 | — | Ссылки, выделение, поиск, рендер блоков, `MarkdownImageElement` и тесты в одном файле |
| [`src/git.rs`](../../src/git.rs) | 2 653 | 9 | Два независимых домена: чтение git/worktrees/diffs и движок `GitTurnDiffBackend` (~1 200 LOC) |

### Архитектурные дефекты и реальные баги, найденные при аудите

> [!WARNING]
> Ниже — конкретные проблемы, которые уже сейчас влияют на надёжность, производительность или инкапсуляцию.

1. **Инверсия и лишние зависимости между крейтами**:
   - [`crates/aera-markdown-preview/Cargo.toml`](../../crates/aera-markdown-preview/Cargo.toml#L11) тянет весь `aera-multibuffer` (с `imara-diff`, `regex`, UI) ради одного `SyntaxHighlighter`/`TokenType`.
   - Корневое приложение импортирует `PromptInput` из `aera-agent-chat` в **12 местах** ([`src/app.rs`](../../src/app.rs#L12), [`src/global_search.rs`](../../src/global_search.rs#L5), [`src/history_view.rs`](../../src/history_view.rs#L5)).
   - `include_bytes!("../../../assets/icons/...")` в [`block_view.rs`](../../crates/aera-terminal/src/block_view.rs#L15-L16), [`panel.rs`](../../crates/aera-terminal/src/panel.rs#L13-L17) и [`agent_panel/mod.rs`](../../crates/aera-agent-chat/src/agent_panel/mod.rs#L34) ломает самодостаточность крейтов.
   - **Два глобальных Tokio-рантайма**: [`src/http_client.rs`](../../src/http_client.rs#L22) и [`acp_registry.rs`](../../crates/aera-agent-chat/src/acp_registry.rs#L423).
2. **Синхронный I/O на UI-потоке**:
   - Повторный `Database::open()` (с прогоном `CREATE TABLE` и `PRAGMA table_info`) на каждое сохранение в [`src/workspace.rs`](../../src/workspace.rs#L241), [`src/settings.rs`](../../src/settings.rs#L154) и [`src/app.rs`](../../src/app.rs#L374).
   - Блокирующие `std::fs::read_to_string` внутри ACP-редьюсера ([`model.rs`](../../crates/aera-agent-chat/src/model.rs#L2029)), `fs::write`/`fs::read` аватаров на UI-потоке ([`avatar_settings.rs`](../../crates/aera-agent-chat/src/avatar_settings.rs#L328-L371), [`store.rs`](../../crates/aera-agent-chat/src/agent_panel/store.rs#L1017)) и чтение dropped-файлов ([`text_input.rs`](../../crates/aera-agent-chat/src/text_input.rs#L912)).
3. **Утечки, копипаст-баги и риски паник**:
   - Глобальный хоткей `cmd-w -> CloseWindow` зарегистрирован без контекста внутри библиотечного `aera_agent_chat::init` ([`chat_view.rs`](../../crates/aera-agent-chat/src/chat_view.rs#L77)).
   - Двойной `.with_external_image_viewer(...)` в обеих ветках [`store.rs`](../../crates/aera-agent-chat/src/agent_panel/store.rs#L1312-L1313) и [L1342–L1343](../../crates/aera-agent-chat/src/agent_panel/store.rs#L1342-L1343).
   - Сдвиг байтовых оффсетов в поиске по Unicode (например `İ`) в [`aera-markdown-preview/src/selection.rs`](../../crates/aera-markdown-preview/src/selection.rs#L639-L668).
   - `.expect()` на продакшен-пути в [`acp_registry.rs`](../../crates/aera-agent-chat/src/acp_registry.rs#L431) и [L447](../../crates/aera-agent-chat/src/acp_registry.rs#L447).
   - Строковый протокол с магическими `"__avatar_size__"` / `"__avatar_user_path__"` поверх `ConfigOptionSelected` ([`avatar_settings.rs`](../../crates/aera-agent-chat/src/avatar_settings.rs#L312-L370)).
   - Ленивое создание `Entity` прямо внутри `AeraApp::render` ([`src/app.rs`](../../src/app.rs#L6864-L6882)).
   - Мёртвый демо-код `DEMO_ROW_COUNT = 1001` / `render_list()` в [`src/panel.rs`](../../src/panel.rs#L22) и `#[allow(dead_code)] range_for_item` в [`selection.rs`](../../crates/aera-agent-chat/src/selection.rs#L1339).
4. **Массовое дублирование между крейтами**:
   - UTF-8 / word-boundary утилиты — **6 копий**.
   - Case-insensitive поиск, search bar UI и поля ввода текста — **4 копии**.
   - `clamp_finite_*` и автоскрывающиеся скроллбары (`visible` + `seq` + таймер) — **5+ копий** (и 7 раз внутри одного `AeraApp`).
   - Виртуальная физика скролла + overlay scrollbar — **2 копии** (`multibuffer/element.rs` и `terminal/block_element.rs`).
   - Rich-text selection / hit-testing — **2 копии** (`agent-chat/selection.rs` и `markdown-preview/selection.rs`).
   - Подсветка синтаксиса (`normalize_code_language`, 9 цветов `syn_*`) — **3 копии**.
   - Парсинг SGR — **2 копии** внутри `aera-terminal` (`ansi.rs` vs `screen.rs`).

---

## 2. Целевая архитектура крейтов

```mermaid
flowchart TD
    aera["aera (root shell app)"]
    chat["aera-agent-chat"]
    mb["aera-multibuffer"]
    term["aera-terminal"]
    md["aera-markdown-preview"]
    icons["aera-file-icons"]

    ui["aera-ui (NEW: TextInput, SearchBar, OverlayScrollbar, VirtualScroll, RichTextSelection, Assets)"]
    syntax["aera-syntax (NEW: SyntaxHighlighter, TokenType, SyntaxTheme, normalize_language)"]
    text["aera-text (NEW: UTF-8/word boundaries, case-insensitive search, clamp_finite, base64)"]

    aera --> chat
    aera --> mb
    aera --> term
    aera --> md
    aera --> icons
    aera --> ui

    chat --> mb
    chat --> ui
    chat --> syntax
    chat --> text

    mb --> ui
    mb --> syntax
    mb --> text

    term --> ui
    term --> text

    md --> ui
    md --> syntax
    md --> text

    ui --> text
```

> [!TIP]
> Ключевой выигрыш: `aera-markdown-preview` полностью отвязывается от `aera-multibuffer`, а `src/` перестаёт зависеть от `aera-agent-chat` ради `PromptInput`. Pure-Rust крейты (`aera-text`, `aera-syntax`) тестируются мгновенно без GPUI.

---

## 3. Поэтапный план работ

Принцип выполнения: **каждый этап и подзадача — маленький, изолированный шаг без изменения поведения**, после которого проходят:

```sh
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked
RUSTFLAGS="-D warnings" cargo test --workspace --locked
```

---

### Фаза 0 — Гигиена воркспейса и быстрые фиксы (низкий риск, быстрый эффект)

- [x] **Единый `[workspace.lints]` и `[workspace.dependencies]`** в корневом [`Cargo.toml`](../../Cargo.toml):
  - Вынести общие зависимости (`async-channel`, `serde`, `serde_json`, `futures`, `flate2`, `sha2`, `reqwest`, `tokio`) в `[workspace.dependencies]`.
  - Ввести `[workspace.lints.rust]` и `[workspace.lints.clippy]` (на первом шаге с базовым `clippy::all` + `unwrap_used` + `dbg_macro` + `todo`; `pedantic` дотянем в Фазе 5).
- [x] **Убрать баги и утечки**:
  - Убрать глобальный `cmd-w` из [`chat_view/mod.rs`](../../crates/aera-agent-chat/src/chat_view/mod.rs) и перенести его в `examples/standalone.rs`.
  - Исправить двойной `.with_external_image_viewer` в [`store.rs`](../../crates/aera-agent-chat/src/agent_panel/store.rs).
  - Заменить `.expect()` в [`acp_registry.rs`](../../crates/aera-agent-chat/src/acp_registry.rs) на `Result`.
  - Удалить мёртвый код: `DEMO_ROW_COUNT` / `render_list()` в [`src/panel.rs`](../../src/panel.rs) и `ChatSelection::range_for_item` в [`selection.rs`](../../crates/aera-agent-chat/src/selection.rs).
  - Заменить строковый протокол `"__avatar_*"` в `ConfigOptionSelected` на типизированный enum `AvatarSettingsChanged`.
  - Убрать `include_bytes!("../../../assets/...")` из крейтов (локализованы SVG в `crates/*/assets/icons/`).
- [x] **Унифицировать Tokio runtime**: `src/http_client.rs` переиспользует общий lazy runtime из `aera_agent_chat::acp_registry::tokio_runtime()`.

**Критерий готовности**: зелёный CI, 0 регрессий, закрыты явные баги и дубли зависимостей.

---

### Фаза 1 — Выделение общих крейтов (`aera-text`, `aera-syntax`, `aera-ui`)

Делаем по одному крейту за раз, сразу переводя всех потребителей и удаляя дубликаты.

#### 1.1 `crates/aera-text` (pure Rust, 0 зависимостей от GPUI)
- [x] Перенести и объединить:
  - `clamp_char_boundary`, `prev_char_boundary`, `next_char_boundary`, `word_range_at`, `token_range_at`, `prev_word_boundary`, `next_word_boundary` (убраны 6 копий).
  - `find_case_insensitive_ranges` (переведены `aera-multibuffer`, `aera-agent-chat`, `aera-terminal` и **починен Unicode-баг** в `aera-markdown-preview`).
  - `clamp_finite_f32` / `clamp_finite_f64` / `clamp_finite_f32_or` (убраны 3 копии + защищён `cur_f` в `aera-markdown-preview`).
  - `is_markdown_path`, `encode_base64` / `decode_base64`.
- [x] Покрыть исчерпывающими unit-тестами (ASCII, UTF-8 эмодзи, Unicode case-expansion `İ`, `NaN`/`±Inf`/инвертированные границы).

#### 1.2 `crates/aera-syntax` (pure Rust, 0 зависимостей от GPUI)
- [x] Вынести `SyntaxHighlighter`, `TokenType`, `HighlightSpan` и `normalize_code_language` (убраны 3 копии).
- [x] Удалить зависимость `aera-markdown-preview -> aera-multibuffer`.
- [x] Добавить unit-тесты на токенизацию и определение языка.

#### 1.3 `crates/aera-ui` (общие GPUI-примитивы)
- [x] Вынести `MONOSPACE_FONT` / `monospace_font()` (убраны 6 копий и все захардкоженные `font("Menlo")`).
- [x] Вынести `compute_vertical_thumb`, `paint_vertical_scrollbar_thumb`, `render_scroll_overlay`, `render_uniform_scrollbar_overlay` и `paint_chevron`.
- [x] Вынести самодостаточный `OverlayScrollbar` элемент в `aera-ui` (убраны все `*_scrollbar_visible`/`*_scrollbar_seq`, `ScrollbarKind` и таймеры в `AeraApp`, `HistoryState`, `ChatView`, `AgentPanel`, `MarkdownPreviewView` и `TerminalPanel`).
- [ ] Вынести **`VirtualScrollController`** (общая физика плавного скролла, axis-lock, decay, drag/jump по thumb) — разгружает `multibuffer/element` и `terminal/block_element`.
- [ ] Вынести общие примитивы **rich-text selection** (`SelectableRichText`, `PrepaintReset`, `hit_test_direct`, `hit_test_blocks`, `paint_text_range`) — перевести `aera-markdown-preview` и `aera-agent-chat`.
- [x] Отделить базовый **`TextInput`** (без чат-специфичных картинок/зума) в `aera-ui` (`TextEditCore`, `TextInputTheme`, `element`) и перевести plain-text поля ввода из `src/` и `aera-agent-chat`.

---

### Фаза 2 — Декомпозиция корневого приложения (`src/`)

Главная цель: превратить `src/app.rs` (9 028 LOC) в тонкий координатор (~800–1 200 LOC), а логику и состояние панелей инкапсулировать по доменам.

#### 2.1 Разделение `src/app.rs` на директорию `src/app/`
- [x] Разнести `src/app.rs` (9 028 LOC) на 12 тематических модулей: `src/app/{mod,branch_popover,changes_panel,editor,files_panel,history_panel,markdown,project_popover,review,settings_panel,toolbar,tests}.rs`.
- [x] **Убрать 6 параллельных массивов `[Option<...>; 3]` и сгруппировать поля `AeraApp`**: введены `PanelSlots` (`[PanelSlot; 3]`), `SettingsUiState`, `ProjectPopoverState`, `BranchPopoverState`, `ChangesPanelState`, `FilesPanelState` (66 → 30 полей `AeraApp`), создание панелей вынесено в `sync_panel_entities`.
- [x] Убран вызов `sync_panel_entities` из `Render::render` (вызовы `workspace.select_content` переведены на `AeraApp::select_panel_content`, добавлена инициализация в `new`/`new_for_test`) и введён `EditorMode` внутри `PanelSlot`.

#### 2.2 Рефакторинг `src/git.rs`, `src/storage.rs`, `src/settings.rs`
- [x] **Разделить `src/git.rs` (2 653 LOC)** на `src/git/{mod,diff,worktree,turn_diff,tests}.rs`.
- [x] **Устранить многократный `Database::open()`** ([`src/storage.rs`](../../src/storage.rs)) — единый handle/actor `AppDatabase` (`StartupSnapshot` при старте, асинхронные записи, `flush` при выходе).
- [x] **Разделить `src/settings.rs` (1 536 LOC)** на `src/settings/{mod,yaml,theme_adapters,registry,tests}.rs`.

---

### Фаза 3 — Декомпозиция `crates/aera-agent-chat` (~37.3k LOC)

Самый крупный и активно меняемый крейт. Делаем в 4 последовательных шага:

#### 3.1 `model.rs` (3 701 LOC) → `model/`
- [x] Разбить на `model/{mod,acp_reducer,tool_extract,snapshots,tests}.rs`.
- [x] **Убрать синхронный `std::fs::read_to_string`** из `apply_acp_notification` / `tool_extract` (плюс `acp_client` -> `tokio::fs`, аватары/удаление профиля в `store.rs` и `list_subfolders` в `aera-terminal` перенесены в `background_executor`).
- [ ] Отвязать `ChatSessionModel::default()` от `acp_mock` и (опционально) заменить перегруженные поля `ChatBlockItem` на `BlockPayload`.

#### 3.2 `text_input.rs` (2 629 LOC) и `selection.rs` (1 778 LOC)
- [x] Разделить `text_input.rs` на `inline_image.rs` (математика, зум, нормализация PNG, zoom pill) и `text_input/{mod,element}.rs`.
- [x] Из `selection.rs` перенесены inline-парсер Markdown и раскладка таблиц в `markdown/{mod,inline}.rs`, а GPUI-элементы трекинга (`PrepaintReset`, `PostListSync`, `TrackRowBounds`, `TrackQuoteBounds`) — в `chat_view/tracking.rs`.

#### 3.3 `chat_view.rs` (5 998 LOC) + `blocks_ui.rs` (2 620 LOC) → `chat_view/` и `blocks_ui/`
- [x] Разбить `chat_view.rs` на `chat_view/{mod,acp,inline_quotes,popovers,queue,scroll,search,turn_diff_ui}.rs`.
- [x] Разбить `blocks_ui.rs` на `blocks_ui/{mod,composer,tools,tests}.rs`.
- [x] Сгруппировать 83 поля `ChatView` в 8 `pub(crate)` доменных под-структур (`ChatScrollState`, `ChatSelectionState`, `ChatAvatarState`, `ChatUiOverlays`, `ChatRenderCache`, `ChatTurnDiffState`, `AcpRuntimeState`, `ComposerQueueState`), сузить публичность и объединить `ChatView::new`/`new_acp` через `init_common` (+ вычистить открывшийся мёртвый код в `quote.rs`/`selection.rs`).
- [x] Объединить 3 пайплайна inline quotes в `chat_view/inline_quotes.rs` (`create_inline_quote_inputs`, `observe_quote_peer`, `render_external_inline_quote_slot`) и убрать синхронный I/O аватаров в `store.rs`.

#### 3.4 `agent_panel/` (6 237 LOC) и `ui_tests.rs` (5 652 LOC)
- [x] В `agent_panel/store.rs`: выделен `attach_chat_subscriptions(...)` (убрано 3× дублирование подписок).
- [x] Из `agent_panel/mod.rs` вынесены `sessions_view.rs`, `agents_picker.rs`, `tests.rs`.
- [x] Разбить `ui_tests.rs` (5 652 LOC) на `ui_tests/{mod,scrolling_layout,queue_permissions,inline_quotes_chat,inline_quotes_external,turn_diff_images}.rs`.
- [ ] Разбить 498-строчный `render_saved_sessions`, 690-строчный `render_registry` и 32 поля `AgentSessionStore` по доменам.

---

### Фаза 4 — Декомпозиция `aera-multibuffer`, `aera-terminal`, `aera-markdown-preview`

#### 4.1 `crates/aera-multibuffer` (17 448 LOC)
- [x] `view.rs` (4 688 LOC) → `view/{mod,editing,navigation,inline_quotes,search_bar,tests}.rs`.
- [x] `element.rs` (2 767 LOC) → `element/{mod,helpers,scroll_clamp_tests}.rs`.
- [x] Разбит 1 500-строчный `Element::paint` на `element/{mod,events,paint}.rs`, а `CachedLine::Header` обёрнут в `Box<CachedHeader>` (убран `#[allow(clippy::large_enum_variant)]`).
- [ ] Разбить `multibuffer/mod.rs` / `multibuffer/buffer.rs` / `display/display_map.rs`.

#### 4.2 `crates/aera-terminal` (11 001 LOC)
- [x] `block_element.rs` (2 974 LOC) → `block_element/{mod,scroll_state,layout,helpers}.rs`.
- [x] `block_view.rs` (2 083 LOC) → `block_view/{mod,folder_menu,input_element}.rs`.
- [x] `panel.rs` (1 719 LOC) → `panel/{mod,tab}.rs`.
- [x] Закрыть публичные модули в `aera-terminal/src/lib.rs`, добавить `aera_terminal::init(cx)`, перевести переименование вкладок на `aera_ui::TextInput`, вынести `vt_input.rs` из `interactive_view.rs`, объединить парсинг SGR в `color.rs` (`apply_sgr_params`) для `ansi.rs` и `screen.rs`.

#### 4.3 `crates/aera-markdown-preview` (4 793 LOC)
- [x] `view.rs` (2 805 LOC) → `view/{mod,image_element,links,tests}.rs`.
- [x] В `parser.rs` (1 134 LOC) разбит 520-строчный цикл `parse_markdown` на методы `ParseState`.

---

### Фаза 5 — Контракты API, строгие линты и закрытие пробелов в тестах

- [x] **Сузить публичный API (`lib.rs`)**: закрыты внутренние `pub mod` в `aera-multibuffer`, `aera-markdown-preview` и 14 внутренних модулей в `aera-agent-chat`, наружу оставлены явные `pub use` фасады (`ClearSelection`, `LexerState`, `WorktreeOption` и т.д.).
- [x] **Включить `clippy::pedantic = "warn"`** в `[workspace.lints.clippy]` на все библиотечные крейты (включая `aera-agent-chat`, `aera-multibuffer`, `aera-terminal`), убрать `#[allow(clippy::unwrap_used)]` в `project_search.rs`, вычистить все предупреждения и мёртвый код под `RUSTFLAGS="-D warnings"`.
- [x] **Закрыть ключевые пробелы в unit-тестах** и доработать `aera-syntax`:
  - `aera-syntax`: добавлена поддержка многострочных комментариев (`/* ... */`, вложенные в Rust/Swift/Kotlin, HTML `<!-- ... -->`, различение Rust lifetimes vs char literals) + прокидывание `LexerState` во все 3 рендерера кода (`aera-multibuffer`, `aera-markdown-preview`, `aera-agent-chat`) + 7 unit-тестов;
  - `aera-multibuffer/src/multibuffer/excerpt.rs` — добавлены прямые unit-тесты (`lineno` encoding + `DiffHunk::new`/`lines`);
  - `aera-agent-chat/src/turn_diff.rs` — добавлены unit-тесты (`EditedFileItem`, `EditedFilesSummary`, `TurnDiffSnapshot`, `normalize_rel_path`).
- [ ] **Аудит `let _ = ...`** в критичных путях (особенно файловые операции в `aera-agent-chat` и `storage.rs`) — логировать ошибки или пробрасывать наверх вместо молчаливого проглатывания.

---

## 4. Приоритизация и ожидаемый эффект

| Фаза | Усилия | Риск | Главная отдача |
| --- | :---: | :---: | --- |
| **Фаза 0** (Гигиена + фиксы) | Малые | Минимальный | Закрыты реальные баги, утечка `cmd-w`, единые зависимости |
| **Фаза 1** (`aera-text`, `aera-syntax`, `aera-ui`) | Средние | Низкий | Чистый граф зависимостей, минус ~3 000+ LOC дублирования, фикс Unicode-поиска |
| **Фаза 2** (`src/app.rs` + `git` + `storage`) | Средние | Средний | Разгрузка самого горячего файла проекта (39 коммитов, 9k LOC → модули), нет лишних `Database::open` |
| **Фаза 3** (`aera-agent-chat`) | Большие | Средний | Разгрузка `chat_view.rs` / `model.rs` / `agent_panel`, убран синхронный I/O с UI-потока |
| **Фаза 4** (`multibuffer`, `terminal`, `md-preview`) | Большие | Средний | Разбиты `paint()` на 1.5k/1.1k LOC, унифицирован `aera_terminal::init` |
| **Фаза 5** (API, `pedantic`, тесты) | Средние | Низкий | Зафиксированные границы крейтов и строгий контроль качества в CI |

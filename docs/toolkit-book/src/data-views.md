# Tables, trees, and long lists

Building thousands of rows eagerly wastes layout and memory. The toolkit provides virtualized lists, grids, sortable tables, tree hierarchies, drag-to-reorder cards, and memoized subtrees for data-heavy views.

The complete program for this chapter is `crates/meridian-toolkit-book/src/bin/guide-data.rs`:

```sh
cargo run -p meridian-toolkit-book --bin guide-data
```

## Virtualized lists and grids

`lazy_list` builds variable-height rows only while they intersect an enclosing `scroll` viewport, using an estimated row height for unmeasured items. `lazy_grid` does the same for fixed-size cells and adapts column counts automatically with `.fit_columns(min, max)`.

Scroll viewports propagate through vertical `col!`, `overlay!`, and `stack` containers inside a `scroll`, so a `lazy_list` and `lazy_grid` can sit below a header in one scroll view and still virtualize cleanly:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-data.rs:lazy_scroll}}
```

Give every `scroll` view (or its enclosing page) bounded height via `.expand()`, `.min_size(...)`, or `Page::scrolled`; an unconstrained scroll container collapses to `0 x 0`.

## Sortable tables and tree rows

`table` pairs `TableColumn` definitions with a row count and a lazy `(row, column)` cell builder. Because `Table` implements `Widget`, layout modifiers such as `.min_size(...)`, `.expand()`, and `.margin(...)` work directly on it.

- Call `.sorted(active, on_sort)` to enable clickable column headers with sort arrows. Set `.sort_desc_first()` on numeric columns like size or memory.
- Call `.row_selected(|row| ...)` (or `.selection(&selection)`) to highlight chosen rows.
- Call `.tree(|row| ...)` returning `TreeRow::branch(depth, expanded, toggle_msg)` or `TreeRow::leaf(depth)` to render hierarchical disclosure chevrons and depth indentation in column 0.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-data.rs:table_tree}}
```

## Reorderable cards

`Reorder<K>` handles drag-by-handle row reordering with recessed drop slots and spring shuffling. Place `drag_handle()` at the start of each row, render the group with `reorder.card(...)`, overlay `reorder.lifted(...)` with `Page::over`, and process events with `reorder.update_list(&event, &order)` (or `reorder.update` for multi-group and container targets):

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-data.rs:reorder}}
```

## Memoizing subtrees

`memo(data, build)` caches the retained subtree returned by a plain function pointer `fn(&D) -> View<M>` and rebuilds it only when `data != previous`.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-data.rs:memo}}
```

When embedding a memoized child inside a parent with a different message type, call `.map(...)` with a zero-sized mapper (an enum variant constructor like `Message::Summary` or a non-capturing closure) and attach a stable `.key(...)` if siblings come and go:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-data.rs:memo_call}}
```

Zero-sized mappers preserve memo cache hits across frames. Capturing closures invalidate the cache whenever the closure environment could differ, so keep dynamic state in `data` and pass a plain mapper.

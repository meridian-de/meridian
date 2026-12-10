use meridian_testing::hig::{self, Cited};
use meridian_toolkit::hig::Entry;

#[test]
fn the_guidelines_give_the_values_the_widgets_use() {
    let presets: Vec<(&str, u32)> = meridian_accent::NAMED
        .iter()
        .map(|preset| (preset.name, preset.color))
        .collect();
    let mut cited = Cited::default();
    for entry in meridian_toolkit::hig::entries(&presets, meridian_accent::surface_tint(1.0)) {
        match entry {
            Entry::Value(name, what, shown) => cited.value(name, what, shown),
            Entry::Table(name, head, rows) => cited.table(name, head, &rows),
        }
    }
    hig::check(
        &cited,
        "values",
        "# Values\n\n\
         Every number these pages give is one of these, written from the values\n\
         Meridian's widgets are drawn with, so the two never differ.",
        "what the widgets use",
        "MERIDIAN_HIG_WRITE=1 cargo test -p meridian-toolkit --features testing --test toolkit hig",
    );
}

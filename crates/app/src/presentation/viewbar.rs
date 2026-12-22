//! Folder title row model (design v0.4): name, counts, auto badge. Pure.

pub(crate) fn badge(auto: bool, density: &str) -> Option<String> {
    auto.then(|| format!("Auto · {density}"))
}

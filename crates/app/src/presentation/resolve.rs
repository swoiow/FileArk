//! View and density are separately scoped. A rendered native adapter and
//! session's last view are never sources of a folder preference.

use crate::auto_view::Suggestion;
use crate::layout::Density;
use crate::session::FolderView;
use crate::views::View;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    ExplicitFolder,
    SharedPreset,
    AutoProposal,
    Default,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Choice<T> {
    value: Option<T>,
    origin: Origin,
}

impl<T: Copy> Choice<T> {
    fn resolve(
        explicit: Option<T>,
        shared: Option<T>,
        automatic: Option<T>,
        built_in: Option<T>,
    ) -> Self {
        let (value, origin) = if explicit.is_some() {
            (explicit, Origin::ExplicitFolder)
        } else if shared.is_some() {
            (shared, Origin::SharedPreset)
        } else if built_in.is_some() {
            (built_in, Origin::Default)
        } else if automatic.is_some() {
            (automatic, Origin::AutoProposal)
        } else {
            (None, Origin::Default)
        };
        Self { value, origin }
    }

    fn explicit(self) -> Option<T> {
        if self.origin == Origin::ExplicitFolder {
            self.value
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Resolved {
    view: Choice<View>,
    density: Choice<Density>,
}

impl Resolved {
    pub(crate) fn resolve(
        explicit: Option<&FolderView>,
        shared: Option<&FolderView>,
        proposal: Option<Suggestion>,
        built_in: Option<View>,
    ) -> Self {
        let view = |f: &FolderView| (!f.view.is_empty()).then(|| View::parse(&f.view));
        let density =
            |f: &FolderView| (!f.density.is_empty()).then(|| Density::from_name(&f.density));
        // A place's built-in preset suppresses composition, as before.
        let proposal = proposal.filter(|_| built_in.is_none());
        Self {
            view: Choice::resolve(
                explicit.and_then(view),
                shared.and_then(view),
                proposal.map(|p| p.view),
                built_in,
            ),
            density: Choice::resolve(
                explicit.and_then(density),
                shared.and_then(density),
                proposal.map(|p| p.density),
                None,
            ),
        }
    }

    pub(crate) fn view(self) -> Option<View> {
        self.view.value
    }

    pub(crate) fn density(self) -> Option<Density> {
        self.density.value
    }

    pub(crate) fn view_auto(self) -> bool {
        self.view.origin == Origin::AutoProposal
    }

    /// An Auto request can remove an explicit view even when a preset wins.
    /// An inherited preset with no explicit override has nothing to relinquish.
    pub(crate) fn can_relinquish_view_to(self, candidate: Self) -> bool {
        candidate.view_auto() || self.view.explicit().is_some()
    }

    pub(crate) fn choose_view(&mut self, view: View) {
        self.view = Choice {
            value: Some(view),
            origin: Origin::ExplicitFolder,
        };
    }

    pub(crate) fn saved_view(self) -> String {
        self.view.explicit().map_or(String::new(), |v| v.name().to_string())
    }

    pub(crate) fn saved_density(self) -> String {
        self.density.explicit().map_or(String::new(), |d| d.name().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(view: &str, density: &str) -> FolderView {
        FolderView {
            view: view.into(),
            density: density.into(),
            sort: (0, false),
            group: None,
            cols: Vec::new(),
        }
    }

    #[test]
    fn each_dimension_inherits_independently() {
        let local = saved("list", "");
        let preset = saved("details", "compact");
        let p = Suggestion {
            view: View::Icons,
            density: Density::Gallery,
        };
        let r = Resolved::resolve(Some(&local), Some(&preset), Some(p), None);
        assert_eq!(r.view(), Some(View::List));
        assert_eq!(r.density(), Some(Density::Compact));
        assert_eq!(r.saved_view(), "list");
        assert_eq!(r.saved_density(), "");
    }

    #[test]
    fn explicit_view_does_not_lock_auto_density_and_refresh_is_a_pair() {
        let media = Suggestion {
            view: View::Icons,
            density: Density::Gallery,
        };
        let docs = Suggestion {
            view: View::Details,
            density: Density::Compact,
        };
        let mut first = Resolved::resolve(None, None, Some(media), None);
        first.choose_view(View::List);
        assert_eq!(first.saved_view(), "list");
        assert_eq!(first.saved_density(), "");
        let local = saved(&first.saved_view(), &first.saved_density());
        let refreshed = Resolved::resolve(Some(&local), None, Some(docs), None);
        assert_eq!(refreshed.view(), Some(View::List));
        assert_eq!(refreshed.density(), Some(Density::Compact));
        assert_eq!(
            Resolved::resolve(None, None, Some(docs), None).view(),
            Some(View::Details)
        );
        assert_eq!(Resolved::resolve(None, None, None, None).view(), None);
        assert_eq!(Resolved::resolve(None, None, None, None).density(), None);
    }

    #[test]
    fn auto_view_may_clear_an_explicit_override_but_not_a_winning_preset() {
        let preset = saved("details", "compact");
        let local = saved("list", "roomy");
        let proposal = Some(Suggestion {
            view: View::Icons,
            density: Density::Gallery,
        });
        let inherited = Resolved::resolve(None, Some(&preset), proposal, None);
        assert!(!inherited.can_relinquish_view_to(inherited));
        let manual = Resolved::resolve(Some(&local), Some(&preset), proposal, None);
        let reset = saved("", "roomy");
        let candidate = Resolved::resolve(Some(&reset), Some(&preset), proposal, None);
        assert!(manual.can_relinquish_view_to(candidate));
        assert_eq!(candidate.view(), Some(View::Details));
        assert_eq!(candidate.saved_density(), "roomy");
        let auto = Resolved::resolve(Some(&reset), None, proposal, None);
        assert!(auto.can_relinquish_view_to(auto));
        assert_eq!(auto.view(), Some(View::Icons));
    }

    #[test]
    fn a_saved_density_does_not_make_auto_view_a_saved_choice() {
        let explicit = saved("", "roomy");
        let p = Suggestion {
            view: View::Icons,
            density: Density::Gallery,
        };
        let r = Resolved::resolve(Some(&explicit), None, Some(p), None);
        assert!(r.view_auto());
        assert_eq!(r.saved_view(), "");
        assert_eq!(r.saved_density(), "roomy");
    }
}

//! The most characters each stored text may have, as the migrations declare them. Every database
//! then stores exactly what was checked: none refuses a value another would keep.

/// Ids, entitlements and products.
pub(crate) const ID: usize = 255;
/// Event types.
pub(crate) const EVENT_TYPE: usize = 64;
/// Stores, environments and period types.
pub(crate) const LABEL: usize = 32;
/// Webhook API versions.
pub(crate) const API_VERSION: usize = 16;

/// Whether `value` has no more than `most` characters.
pub(crate) fn fits(value: &str, most: usize) -> bool {
    value.chars().nth(most).is_none()
}

/// The first of these values that doesn't fit: its name and the most characters it may have.
pub(crate) fn first_too_long<'a>(
    values: impl IntoIterator<Item = (&'static str, Option<&'a str>, usize)>,
) -> Option<(&'static str, usize)> {
    values
        .into_iter()
        .find(|(_, value, most)| value.is_some_and(|value| !fits(value, *most)))
        .map(|(name, _, most)| (name, most))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_is_counted_in_characters() {
        assert!(fits("", 0));
        assert!(!fits("a", 0));
        assert!(fits("ééé", 3));
        assert!(!fits("éééé", 3));
        assert!(fits(&"x".repeat(255), ID));
        assert!(!fits(&"x".repeat(256), ID));
    }

    #[test]
    fn the_first_value_that_does_not_fit_is_named() {
        assert_eq!(first_too_long([("a", Some("xx"), 2), ("b", None, 0)]), None);
        assert_eq!(
            first_too_long([("a", Some("xx"), 2), ("b", Some("xxx"), 2), ("c", Some("xxxx"), 3)]),
            Some(("b", 2))
        );
    }

    proptest::proptest! {
        #[test]
        fn a_value_fits_when_it_has_no_more_characters_than_allowed(value in "\\PC{0,40}", most in 0_usize..40) {
            proptest::prop_assert_eq!(fits(&value, most), value.chars().count() <= most);
            let named = first_too_long([("value", Some(value.as_str()), most)]);
            proptest::prop_assert_eq!(named.is_none(), fits(&value, most));
        }
    }
}

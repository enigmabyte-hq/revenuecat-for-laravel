//! Typed identifiers, so a RevenueCat app user id can't be passed where your user id belongs, and
//! an entitlement can't be named with a typo.

use std::fmt;

use serde::Serialize;

macro_rules! text_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wrap an id. There is no `From` conversion, so every place that turns text into
            /// this kind of id says so.
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            /// The id as text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// The id as text, owned.
            #[must_use]
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($name), self.0)
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }
    };
}

text_id! {
    /// Your application's id for one of its users, stored as text so integer, UUID and ULID keys
    /// all fit.
    UserId
}

text_id! {
    /// The id your mobile app logged in to RevenueCat with, or one RevenueCat made up for a
    /// customer who hadn't logged in (`$RCAnonymousID:...`).
    AppUserId
}

impl UserId {
    /// The id of the user with this key, written as text: an integer, a UUID, a ULID.
    ///
    /// ```
    /// use revenuecat_for_laravel::UserId;
    ///
    /// assert_eq!(UserId::from_key(42_i64), UserId::new("42"));
    /// ```
    pub fn from_key(key: impl fmt::Display) -> Self {
        Self(key.to_string())
    }
}

impl AppUserId {
    /// Whether RevenueCat made this id up for a customer who hadn't logged in.
    #[must_use]
    pub fn is_anonymous(&self) -> bool {
        self.0.starts_with("$RCAnonymousID:")
    }
}

/// The entitlements your app defines in RevenueCat. Declare them with
/// [`entitlements!`](crate::entitlements), which writes this for you.
pub trait EntitlementId: Copy + Eq + fmt::Debug + Send + Sync + 'static {
    /// Every entitlement, in declaration order.
    const ALL: &'static [Self];

    /// The entitlement's identifier in RevenueCat.
    fn identifier(self) -> &'static str;

    /// The entitlement with this identifier in RevenueCat, if it is one of yours.
    #[must_use]
    fn from_identifier(identifier: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|entitlement| entitlement.identifier() == identifier)
    }
}

/// Declare your app's entitlements as an enum, each with its identifier in RevenueCat:
///
/// ```
/// revenuecat_for_laravel::entitlements! {
///     pub enum Access {
///         Pro = "pro",
///         AdsFree = "ads_free",
///     }
/// }
///
/// use revenuecat_for_laravel::EntitlementId;
///
/// assert_eq!(Access::Pro.identifier(), "pro");
/// assert_eq!(Access::from_identifier("ads_free"), Some(Access::AdsFree));
/// ```
///
/// Then [`RevenueCat::has_active`](crate::RevenueCat::has_active) takes `Access::Pro`, and a
/// misspelt entitlement doesn't compile. Two variants with the same identifier don't compile
/// either:
///
/// ```compile_fail
/// revenuecat_for_laravel::entitlements! {
///     enum Access {
///         Pro = "pro",
///         AlsoPro = "pro",
///     }
/// }
/// ```
#[macro_export]
macro_rules! entitlements {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident = $identifier:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        $vis enum $name {
            $( $(#[$variant_meta])* $variant, )+
        }

        impl $crate::EntitlementId for $name {
            const ALL: &'static [Self] = &[$( Self::$variant ),+];

            fn identifier(self) -> &'static str {
                match self {
                    $( Self::$variant => $identifier, )+
                }
            }
        }

        const _: () = {
            #[allow(dead_code)]
            #[deny(unreachable_patterns)]
            fn identifiers_are_unique(identifier: &str) {
                match identifier {
                    $( $identifier => {} )+
                    _ => {}
                }
            }
        };
    };
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    crate::entitlements! {
        enum Access {
            Pro = "pro",
            AdsFree = "ads_free",
            Lifetime = "lifetime",
        }
    }

    #[test]
    fn every_entitlement_is_found_by_its_identifier() {
        assert_eq!(Access::ALL, [Access::Pro, Access::AdsFree, Access::Lifetime]);
        for &access in Access::ALL {
            assert_eq!(Access::from_identifier(access.identifier()), Some(access));
        }
        assert_eq!(Access::Pro.identifier(), "pro");
        assert_eq!(Access::from_identifier("Pro"), None);
    }

    proptest! {
        #[test]
        fn text_that_is_no_identifier_finds_nothing(text in "\\PC*") {
            let found = Access::from_identifier(&text);
            prop_assert_eq!(found.is_some(), ["pro", "ads_free", "lifetime"].contains(&text.as_str()));
            prop_assert!(found.is_none_or(|access| access.identifier() == text));
        }

        #[test]
        fn ids_keep_their_text(text in "\\PC*") {
            let user = UserId::new(text.clone());
            prop_assert_eq!(user.as_str(), text.as_str());
            prop_assert_eq!(user.to_string(), text.clone());
            prop_assert!(user == text.as_str());
            prop_assert_eq!(serde_json::to_value(&user).unwrap(), serde_json::Value::String(text.clone()));
            prop_assert_eq!(AppUserId::new(text.clone()).into_string(), text);
        }
    }

    #[test]
    fn anonymous_ids_are_recognised() {
        assert!(AppUserId::new("$RCAnonymousID:8f2").is_anonymous());
        assert!(!AppUserId::new("42").is_anonymous());
        assert!(!AppUserId::new("x$RCAnonymousID:8f2").is_anonymous());
        assert_eq!(format!("{:?}", UserId::new("42")), r#"UserId("42")"#);
    }
}

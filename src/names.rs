//! The names RevenueCat gives stores, store environments, billing periods and cancellation
//! reasons, as enums that keep any name this release doesn't know.

use std::fmt;

use serde::Serialize;

macro_rules! named {
    (
        $(#[$meta:meta])*
        $name:ident {
            $( $variant:ident = $text:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        ///
        /// It compares with its name, so `value == "NAME"` works.
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $(
                #[doc = concat!("`", $text, "`")]
                $variant,
            )+
            /// Any other, by its name in upper case.
            Other(String),
        }

        impl $name {
            /// The one with this name, in any case.
            #[must_use]
            pub fn from_name(name: &str) -> Self {
                let name = name.trim().to_uppercase();
                match name.as_str() {
                    $( $text => Self::$variant, )+
                    _ => Self::Other(name),
                }
            }

            /// Its name, as RevenueCat's webhooks write it.
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    $( Self::$variant => $text, )+
                    Self::Other(name) => name,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.as_str() == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.as_str() == *other
            }
        }
    };
}

named! {
    /// The store a purchase was made in.
    Store {
        Amazon = "AMAZON",
        AppStore = "APP_STORE",
        MacAppStore = "MAC_APP_STORE",
        Paddle = "PADDLE",
        PlayStore = "PLAY_STORE",
        Promotional = "PROMOTIONAL",
        RcBilling = "RC_BILLING",
        Roku = "ROKU",
        Stripe = "STRIPE",
        TestStore = "TEST_STORE",
    }
}

named! {
    /// A store environment purchases are made in: `PRODUCTION` for real purchases, `SANDBOX` for
    /// test purchases (the stores' sandboxes, `TestFlight`, RevenueCat's test store).
    Environment {
        Production = "PRODUCTION",
        Sandbox = "SANDBOX",
    }
}

impl Environment {
    /// Every environment RevenueCat has.
    pub const ALL: [Self; 2] = [Self::Production, Self::Sandbox];
}

named! {
    /// The kind of billing period a purchase is in.
    PeriodType {
        Normal = "NORMAL",
        Trial = "TRIAL",
        Intro = "INTRO",
        Promotional = "PROMOTIONAL",
        Prepaid = "PREPAID",
    }
}

named! {
    /// Why a `CANCELLATION` happened.
    CancelReason {
        Unsubscribe = "UNSUBSCRIBE",
        BillingError = "BILLING_ERROR",
        DeveloperInitiated = "DEVELOPER_INITIATED",
        PriceIncrease = "PRICE_INCREASE",
        CustomerSupport = "CUSTOMER_SUPPORT",
        Unknown = "UNKNOWN",
        SubscriptionPaused = "SUBSCRIPTION_PAUSED",
        CommitmentUnsubscribe = "COMMITMENT_UNSUBSCRIBE",
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn documented_names_have_variants() {
        for name in [
            "AMAZON",
            "APP_STORE",
            "MAC_APP_STORE",
            "PADDLE",
            "PLAY_STORE",
            "PROMOTIONAL",
            "RC_BILLING",
            "ROKU",
            "STRIPE",
            "TEST_STORE",
        ] {
            assert!(!matches!(Store::from_name(name), Store::Other(_)), "{name}");
            assert_eq!(Store::from_name(name).as_str(), name);
        }
        for name in ["NORMAL", "TRIAL", "INTRO", "PROMOTIONAL", "PREPAID"] {
            assert!(!matches!(PeriodType::from_name(name), PeriodType::Other(_)), "{name}");
            assert_eq!(PeriodType::from_name(name).as_str(), name);
        }
        for name in [
            "UNSUBSCRIBE",
            "BILLING_ERROR",
            "DEVELOPER_INITIATED",
            "PRICE_INCREASE",
            "CUSTOMER_SUPPORT",
            "UNKNOWN",
            "SUBSCRIPTION_PAUSED",
            "COMMITMENT_UNSUBSCRIBE",
        ] {
            assert!(
                !matches!(CancelReason::from_name(name), CancelReason::Other(_)),
                "{name}"
            );
            assert_eq!(CancelReason::from_name(name).as_str(), name);
        }
        for name in ["PRODUCTION", "SANDBOX"] {
            assert!(Environment::ALL.contains(&Environment::from_name(name)), "{name}");
            assert_eq!(Environment::from_name(name).as_str(), name);
        }
    }

    #[test]
    fn names_are_read_in_any_case_and_compare_with_text() {
        assert_eq!(Store::from_name(" app_store "), Store::AppStore);
        assert_eq!(Store::AppStore, "APP_STORE");
        assert_eq!(Store::AppStore, *"APP_STORE");
        assert_ne!(Store::AppStore, "PLAY_STORE");
        assert_eq!(Store::AppStore.to_string(), "APP_STORE");
        assert_eq!(serde_json::to_value(Store::PlayStore).unwrap(), "PLAY_STORE");
        assert_eq!(Environment::from_name("Sandbox"), Environment::Sandbox);
        assert_eq!(
            Environment::from_name("staging"),
            Environment::Other("STAGING".to_owned())
        );
        assert_eq!(
            CancelReason::from_name("customer_support"),
            CancelReason::CustomerSupport
        );
        assert_eq!(PeriodType::from_name("trial"), PeriodType::Trial);
    }

    proptest! {
        #[test]
        fn a_name_is_kept_in_upper_case(name in "[A-Za-z_ ]{0,16}") {
            let expected = name.trim().to_uppercase();

            prop_assert_eq!(Store::from_name(&name).to_string(), expected.clone());
            prop_assert_eq!(Environment::from_name(&name).to_string(), expected.clone());
            prop_assert_eq!(PeriodType::from_name(&name).to_string(), expected.clone());
            prop_assert_eq!(CancelReason::from_name(&name).to_string(), expected.clone());
            prop_assert_eq!(Store::from_name(Store::from_name(&name).as_str()), Store::from_name(&name));
            // Only a name RevenueCat documents gets a variant of its own.
            prop_assert_eq!(
                matches!(Environment::from_name(&name), Environment::Other(_)),
                !["PRODUCTION", "SANDBOX"].contains(&expected.as_str())
            );
        }
    }
}

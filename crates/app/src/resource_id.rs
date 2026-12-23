//! Which resource something is about: its service, the Region it lives in and
//! its name, each on its own. Two Regions can hold a table of the same name,
//! so a name alone (or one with its Region written into it) names neither.

use crate::session::{Call, Sent};

/// The services with one namespace across every Region (as the emulator
/// has them: SES's identities are shared).
const GLOBAL: &[&str] = &["s3", "iam", "ses"];

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    /// The signing name (`dynamodb`).
    pub service: String,
    /// The Region it lives in; `None` for a service that has one namespace
    /// across them all.
    pub region: Option<String>,
    pub name: String,
}

impl ResourceId {
    /// The resource `name` of `service` in `region` (the default one, when
    /// not said).
    pub fn new(service: &str, region: Option<&str>, name: impl Into<String>) -> Self {
        let region = (!GLOBAL.contains(&service)).then(|| {
            region
                .filter(|r| !r.is_empty())
                .unwrap_or(crate::engine::REGION)
                .to_string()
        });
        ResourceId {
            service: service.to_string(),
            region,
            name: name.into(),
        }
    }

    /// The Region its calls are signed for.
    pub fn region(&self) -> &str {
        self.region.as_deref().unwrap_or(crate::engine::REGION)
    }

    /// The Region, when it is worth saying: not the default one.
    pub fn other_region(&self) -> Option<&str> {
        self.region
            .as_deref()
            .filter(|r| *r != crate::engine::REGION)
    }

    /// What to show: `orders`, `orders (ap-northeast-1)`. Never read back.
    pub fn label(&self) -> String {
        match self.other_region() {
            Some(region) => format!("{} ({region})", self.name),
            None => self.name.clone(),
        }
    }

    /// The function, table or queue `name` that `sent` was made to.
    pub(crate) fn of_sent(sent: &Sent, service: &str, name: &str) -> Self {
        Self::new(service, sent.region().as_deref(), name)
    }

    /// The resource `name` a call named, in the Region it was signed for.
    pub(crate) fn of_call(call: &Call, name: &str) -> Self {
        Self::new(&call.service, call.region.as_deref(), name)
    }
}

impl std::fmt::Display for ResourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_is_its_service_region_and_name() {
        let here = ResourceId::new("dynamodb", None, "orders");
        let there = ResourceId::new("dynamodb", Some("ap-northeast-1"), "orders");
        assert_ne!(here, there);
        assert_eq!(
            here,
            ResourceId::new("dynamodb", Some("us-east-1"), "orders")
        );
        assert_eq!(here.label(), "orders");
        assert_eq!(there.label(), "orders (ap-northeast-1)");
        // A bucket is the same one from any Region.
        assert_eq!(
            ResourceId::new("s3", Some("eu-west-1"), "shop"),
            ResourceId::new("s3", None, "shop")
        );
    }
}

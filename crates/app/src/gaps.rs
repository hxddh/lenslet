//! What AWS Emulator is known not to do yet, from its own issue list: for a
//! failed call, whether the emulator, rather than your code, may be why.

include!(concat!(env!("OUT_DIR"), "/gaps.rs"));

/// The errors that say the emulator cannot do it. Any other is given for a
/// mistake of the caller's too, far more often than for one of the emulator's:
/// that an issue names it there says nothing of this call.
const OWN: &[&str] = &[
    "413",
    "InternalFailure",
    "InternalServerError",
    "InvalidAction",
    "InvalidRuntimeException",
    "NotImplemented",
    "UnknownOperationException",
    "UnknownService",
    "UnsupportedOperation",
    "UnsupportedOperationException",
];

/// What the emulator is known not to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub title: &'static str,
    /// Its issue in the emulator's repository.
    pub url: String,
}

/// The emulator's most severe known gap in `operation` of `service`
/// (Lenslet's names) that answers with `code`.
pub fn known(service: &str, operation: &str, code: &str) -> Option<Known> {
    if !OWN.contains(&code) {
        return None;
    }
    let start = GAPS.partition_point(|g| (g.0, g.1) < (service, operation));
    let best = GAPS[start..]
        .iter()
        .take_while(|g| g.0 == service && g.1 == operation)
        .filter(|g| g.2 == code)
        .min_by_key(|g| g.3)?;
    Some(Known {
        title: best.4,
        url: format!(
            "https://github.com/aws/aws-emulator/blob/{COMMIT}/issues/things-that-do-not-work/{}",
            best.5
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_is_sorted_and_finds_what_it_holds() {
        assert!(
            GAPS.windows(2)
                .all(|w| (w[0].0, w[0].1) <= (w[1].0, w[1].1))
        );
        let g = GAPS.iter().find(|g| g.2 == "NotImplemented").expect("one");
        let found = known(g.0, g.1, g.2).expect("listed");
        assert!(found.url.ends_with(".md"));
        assert_eq!(
            known("s3", "NoSuchOperationAnywhere", "NotImplemented"),
            None
        );
    }

    #[test]
    fn a_mistake_of_the_callers_is_not_the_emulators() {
        let g = GAPS.iter().find(|g| g.2 == "ValidationException");
        let g = g.expect("an issue that names it");
        assert_eq!(known(g.0, g.1, g.2), None);
    }

    #[test]
    fn indexes_every_service_lenslet_serves() {
        for service in ["monitoring", "cognito-idp", "firehose", "dynamodb"] {
            assert!(
                GAPS.iter().any(|g| g.0 == service),
                "no known gaps indexed for {service}"
            );
        }
    }
}

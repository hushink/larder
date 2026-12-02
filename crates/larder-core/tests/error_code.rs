use larder_core::{Error, RiskKind};

#[test]
fn representative_errors_have_stable_codes() {
    assert_eq!(Error::Cancelled.code(), "cancelled");
    assert_eq!(Error::MissingPrivateRoot.code(), "missing_private_root");
    assert_eq!(Error::Source("x".to_owned()).code(), "source");
    assert_eq!(Error::Fetch("x".to_owned()).code(), "fetch");
    assert_eq!(Error::Installer("x".to_owned()).code(), "installer");
    assert_eq!(Error::Receipt("x".to_owned()).code(), "receipt");
    assert_eq!(
        Error::ApprovalDenied {
            software_id: "demo".to_owned()
        }
        .code(),
        "approval_denied"
    );
    assert_eq!(
        Error::UnsupportedSchema {
            found: 2,
            supported: 1
        }
        .code(),
        "unsupported_schema"
    );
    assert_eq!(
        Error::RiskDenied {
            kind: RiskKind::RunScript
        }
        .code(),
        "risk_denied"
    );
}

#[test]
fn distinct_variants_have_distinct_codes() {
    let codes = [
        Error::Plan(String::new()).code(),
        Error::Source(String::new()).code(),
        Error::Fetch(String::new()).code(),
        Error::Installer(String::new()).code(),
        Error::Receipt(String::new()).code(),
        Error::Unsupported(String::new()).code(),
    ];
    let unique: std::collections::HashSet<_> = codes.iter().collect();
    assert_eq!(
        unique.len(),
        codes.len(),
        "error codes must be distinct: {codes:?}"
    );
}

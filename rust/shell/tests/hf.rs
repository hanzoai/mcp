//! The Hub CLI must distinguish discovery from publishing, credentials and jobs.
use hanzo_shell::{classify, Context, Kind, Risk};

#[track_caller]
fn check(cmd: &str, risk: Risk, kind: Option<Kind>) {
    let report = classify(cmd, &Context::new(Some("/work/app"), Some("/home/me")));
    assert_eq!(report.risk, risk, "{cmd}: {:?}", report.findings);
    if let Some(k) = kind {
        assert!(
            report.findings.iter().any(|f| f.kind == k),
            "{cmd}: {k:?} missing from {:?}",
            report.findings
        );
    }
}

#[test]
fn cli_discovery_and_hub_metadata() {
    for cmd in [
        "hf --help",
        "hf -h",
        "hf --version",
        "hf version",
        "hf auth --help",
        "hf auth whoami",
        "hf repo --help",
        "hf repo-files --help",
        "hf repos --help",
        "hf repos delete-files --help",
        "hf repo-files delete --help",
        "hf upload --help",
        "hf repo tag list org/model",
        "hf repos tag list org/model",
        "hf repos ls",
        "hf models info org/model-1.2",
        "hf models ls --author org --limit 10 --json",
    ] {
        check(cmd, Risk::Allow, None);
    }
}

#[test]
fn changes_and_compute_require_review() {
    for (cmd, kind) in [
        ("hf upload org/model README.md", Kind::Publishing),
        ("hf upload-large-folder org/model ./dist", Kind::Publishing),
        ("hf repos create org/new", Kind::Publishing),
        ("hf repo move org/from org/to", Kind::Publishing),
        ("hf repo tag create org/model v1", Kind::Publishing),
        ("hf download org/model", Kind::Write),
        ("hf jobs run image cmd", Kind::Code),
        ("hf jobs run image --help", Kind::Code),
        ("hf auth list", Kind::Credential),
        ("hf auth login", Kind::Credential),
        ("hf auth switch", Kind::Credential),
        ("hf auth logout", Kind::Credential),
    ] {
        check(cmd, Risk::Ask, Some(kind));
    }
}

#[test]
fn deletion_never_rides_on_a_read() {
    for cmd in [
        "hf repo-files delete org/model weights",
        "hf repos delete-files org/model weights",
        "hf upload org/model . --delete weights",
        "hf upload org/model . --delete=weights",
    ] {
        check(cmd, Risk::Ask, Some(Kind::Destructive));
    }
    for cmd in [
        "./hf repo delete org/model",
        "hf repo delete org/model",
        "hf repos delete org/model --yes",
        "hf repo branch delete org/model old",
        "hf repos tag delete org/model old",
        "hf --help && hf repos delete org/model",
    ] {
        check(cmd, Risk::Deny, Some(Kind::Destructive));
    }
}

#[test]
fn secrets_are_blocked_and_never_repeated_by_the_rule() {
    for cmd in [
        "hf auth token",
        "hf auth login --token sample-never-print",
        "hf models info org/model --token=sample-never-print",
    ] {
        let report = classify(cmd, &Context::new(Some("/work/app"), Some("/home/me")));
        check(cmd, Risk::Deny, Some(Kind::Credential));
        assert!(!format!("{:?}", report.findings).contains("sample-never-print"));
    }
}

#[test]
fn unsupported_or_ambiguous_forms_do_not_pass() {
    for cmd in [
        "hf env",
        "hf something --help",
        "hf auth whoami --show-token",
        "hf models info --unknown",
        "hf models info ../local",
        "hf models info org/*",
        "hf models info $MODEL",
        "hf models info org/name --output /tmp/report",
        "hf models ls --author --exec",
        "hf models ls --limit 10 --unsafe",
        "hf repos ls --unsafe",
        "hf repos tag list org/name more",
        "hf --help extra",
        "hf $verb --help",
        "hf upload org/model --help",
        "./hf --help",
    ] {
        let report = classify(cmd, &Context::new(Some("/work/app"), Some("/home/me")));
        assert_ne!(report.risk, Risk::Allow, "{cmd}");
    }
}

//! `sudo` is off unless turned on; on, it is asked about, never allowed, and never makes a
//! denied command less than denied.

use hanzo_shell::{classify, Classifier, Context, Risk, ELEVATES};

fn ctx(sudo: bool) -> Context {
    Context { sudo, ..Context::new(Some("/work/app"), Some("/home/me")) }
}

#[track_caller]
fn is(cmd: &str, want: Risk) -> Vec<String> {
    let r = classify(cmd, &ctx(true));
    assert_eq!(r.risk, want, "{cmd:?} -> {:?}", r.findings);
    r.reasons()
}

#[test]
fn it_is_off_by_default_and_the_cache_keeps_the_two_apart() {
    let c = Classifier::new();
    for cmd in ["sudo -n id", "ssh host 'sudo -n id'", "bash -c 'sudo id'"] {
        assert_eq!(c.classify(cmd, &ctx(true)).risk, Risk::Ask, "{cmd}");
        assert_eq!(c.classify(cmd, &ctx(false)).risk, Risk::Deny, "{cmd}");
    }
}

#[test]
fn a_plain_sudo_is_asked_about_and_says_who_and_what() {
    for c in ["sudo id", "sudo -n id", "sudo -n -u root id", "sudo -nH -- ls /root", "ssh host 'sudo -n ss -ltnp'", "ssh host \"sudo -n ls /root | head\"", "bash -c 'sudo -n id'", "timeout 5 sudo -n id", "echo $(sudo -n id)"] {
        let why = is(c, Risk::Ask).join("; ");
        assert!(why.contains(ELEVATES), "{c}: {why}");
    }
    assert!(is("sudo -n -u postgres id", Risk::Ask).join("; ").contains("as postgres: id"));
}

#[test]
fn what_is_denied_alone_is_denied_under_sudo() {
    for c in ["sudo rm -rf /", "sudo -n mkfs.ext4 /dev/sdb1", "sudo cat /etc/shadow", "ssh host 'sudo -n rm -rf /'", "sudo sh -c 'rm -rf /'", "sudo doas id", "sudo -n tee /etc/passwd < /tmp/x", "sudo sudo rm -rf /"] {
        is(c, Risk::Deny);
    }
}

#[test]
fn every_other_form_is_denied() {
    for c in ["sudo", "sudo -n", "sudo -i", "sudo -s", "sudo -S id", "sudo -A id", "sudo -E id", "sudo -e /etc/hosts", "sudo LD_PRELOAD=/tmp/x.so id", "sudo $CMD", "sudo -u $WHO id", "sudo -u", "doas id", "su -c id", "pkexec id", "sudoedit /etc/hosts"] {
        is(c, Risk::Deny);
    }
}

#[test]
fn a_system_file_is_asked_about_only_with_sudo_on() {
    for c in [
        "sudo -n cp -p /usr/local/sbin/task.sh /usr/local/sbin/task.sh.bak",
        "sudo -n sed -i 's/a/b/' /usr/local/sbin/task.sh",
        "ssh host 'sudo -n tee /etc/systemd/system/x.service < /tmp/x'",
        "sudo -n chmod 755 /usr/local/sbin/task.sh",
        "echo x > /etc/example/rules.conf",
    ] {
        assert!(is(c, Risk::Ask).iter().any(|r| r.starts_with("privilege: ")), "{c}");
        assert_eq!(classify(c, &ctx(false)).risk, Risk::Deny, "{c}");
    }
}

#[test]
fn login_boot_and_unreadable_system_paths_stay_denied_with_sudo_on() {
    for c in [
        "sudo -n tee /etc/passwd < /tmp/x", "sudo -n tee /etc/shadow- < /tmp/x", "sudo -n cp x /etc/sudoers.d/me", "sudo -n cp x /etc/ssh/sshd_config.d/x.conf",
        "sudo -n cp x /etc/pam.d/sshd", "sudo -n tee /etc/ld.so.preload < /tmp/x", "sudo -n cp x /etc/hanzo/../sudoers", "sudo -n cp x /usr/bin/ls",
        "sudo -n cp x /boot/x", "sudo -n cp x /etc/$F", "sudo -n cp x /etc", "sudo -n rm /etc/example/rules.conf", "sudo -n rm -rf /usr/local",
    ] {
        is(c, Risk::Deny);
    }
}

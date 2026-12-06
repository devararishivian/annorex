use annorex_hosts::Host;

#[test]
fn display_name_is_the_product_name() {
    assert_eq!(Host::ClaudeCode.display_name(), "Claude Code");
    assert_eq!(Host::Pi.display_name(), "Pi");
    assert_eq!(Host::OpenCode.display_name(), "OpenCode");
}

#[test]
fn antigravity_is_the_first_host() {
    assert_eq!(Host::Antigravity.display_name(), "Antigravity CLI");
    assert_eq!(Host::ALL[0], Host::Antigravity);
}

#[test]
fn codex_is_the_third_host() {
    assert_eq!(Host::Codex.display_name(), "Codex CLI");
    assert_eq!(Host::ALL[2], Host::Codex);
}

#[test]
fn ohmypi_is_the_last_host() {
    assert_eq!(Host::OhMyPi.display_name(), "OhMyPi");
    assert_eq!(Host::ALL.len(), 6);
    assert_eq!(Host::ALL[5], Host::OhMyPi);
}

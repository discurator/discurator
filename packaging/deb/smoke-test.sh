#!/bin/sh
# Install, upgrade, remove and purge the agent's DEB on this Debian or Ubuntu
# machine or container (as root), and check each step (#830):
# - a fresh install, with packaging/installed-test.sh, which checks the RPM's
#   too: the files, the user, the unit, and that the agent runs;
# - an upgrade, which keeps an edited configuration and token file, with and
#   without a change to the packaged ones, and keeps the service enabled;
# - removal, which leaves those and the state directory, and a reinstall,
#   which takes them up again;
# - a purge, which removes them, but nothing in a library.
# Use a container: it ends with the agent's configuration purged. Nothing
# here runs systemd, so the service itself is never started
# (docs/agents/agent.md, The DEB, says how to try that).
# Usage: smoke-test.sh <deb> <deb-version> [<version>]
set -eu
deb=$(realpath "$1")
version=$2
semver=${3:-$2}
here=$(cd "$(dirname "$0")" && pwd)
export DEBIAN_FRONTEND=noninteractive
work=$(mktemp -d)
# apt's own user reads the package from there.
chmod 755 "$work"
trap 'rm -rf "$work"' EXIT
etc=/etc/discurator-agent
state=/var/lib/discurator-agent

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
ok() { echo "ok: $*"; }
expect() {
    # expect <what> <actual> <expected>
    [ "$2" = "$3" ] || fail "$1 is \"$2\", expected \"$3\""
    ok "$1 is \"$2\""
}
# apt retries a mirror that doesn't answer for a moment, as dnf-install.sh does.
apt() { apt-get -qq -o Acquire::Retries=5 -o Dpkg::Use-Pty=0 "$@"; }
installed() { dpkg-query -W -f '${db:Status-Status} ${Version}' discurator-agent 2>/dev/null; }
enabled() { systemctl --root=/ is-enabled discurator-agent.service 2>/dev/null || true; }
owner() { stat -c '%U:%G %a' "$1"; }

. /etc/os-release
echo "== ${PRETTY_NAME}, $(dpkg --print-architecture), dpkg $(dpkg-query -W -f '${Version}' dpkg)"
apt update
# A real machine has systemd; systemctl and systemd-analyze come with it.
# nss_wrapper is for installed-test.sh.
apt install --no-install-recommends systemd util-linux libnss-wrapper > /dev/null

echo "== the package"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"
expect "the package's version" "$(dpkg-deb -f "$deb" Version)" "$version"
# It goes public as it is, so nothing in it names a private host.
dpkg-deb -R "$deb" "$work/tree"
if grep -rlE 'd6\.fi' "$work/tree"; then fail "the package names a private host (above)"; fi
ok "the package names no private host"
# Looked for in the package: the releases' container images install no
# documentation.
[ -f "$work/tree/usr/share/doc/discurator-agent/README.md" ] || fail "the package has no README.md"
ok "the package has its README.md"

# An earlier version of it, for the upgrades: one with the same files, and
# one whose config.toml this version changes.
sed -i 's/^Version: .*/Version: 0.0.1/' "$work/tree/DEBIAN/control"
dpkg-deb --root-owner-group -b "$work/tree" "$work/same.deb" > /dev/null
echo '# An old line.' >> "$work/tree/etc/discurator-agent/config.toml"
dpkg-deb --root-owner-group -b "$work/tree" "$work/changed.deb" > /dev/null
rm -rf "$work/tree"

echo "== a fresh install"
apt install "$deb"
expect "the package" "$(installed)" "installed $version"
expect "the service, once installed" "$(enabled)" disabled
"$here/../installed-test.sh" "$semver"
expect "the conffiles" "$(dpkg-query -W -f '${Conffiles}' discurator-agent | awk '{print $1}' | sort | tr '\n' ' ' | sed 's/^ *//;s/ *$//')" \
    "$etc/config.toml $etc/token"
apt purge discurator-agent
[ ! -e "$etc" ] || fail "$etc is left after a purge"
ok "a purge leaves no $etc"

# What an admin does: a token, a server, their own mode for the
# configuration, and the service enabled. Then a file in the spool.
edit() {
    echo dsa_test > "$etc/token"
    sed -i 's|^#server = .*|server = "https://discurator.example.org"|' "$etc/config.toml"
    chmod 0644 "$etc/config.toml"
    systemctl --root=/ enable discurator-agent.service 2> /dev/null
    install -d -o discurator-agent -g discurator-agent -m 0750 "$state" "$state/spool"
    echo rip > "$state/spool/kept"
}
# The configuration as edit left it.
kept() {
    expect "$1, the token" "$(cat "$etc/token")" dsa_test
    grep -qx 'server = "https://discurator.example.org"' "$etc/config.toml" || fail "$1: config.toml lost its server"
    expect "$1, config.toml" "$(owner "$etc/config.toml")" "root:discurator-agent 644"
    expect "$1, token" "$(owner "$etc/token")" "root:discurator-agent 640"
    expect "$1, $etc" "$(owner "$etc")" "root:discurator-agent 750"
    [ -f "$state/spool/kept" ] || fail "$1: the spool is gone"
}

echo "== an upgrade, with the packaged configuration as it was"
dpkg -i "$work/same.deb"
edit
# With no terminal, dpkg fails if it has a question to ask.
apt install "$deb" < /dev/null
expect "the package" "$(installed)" "installed $version"
kept "after the upgrade"
[ ! -e "$etc/config.toml.dpkg-dist" ] || fail "the upgrade left a config.toml.dpkg-dist, though nothing changed"
expect "the service, after the upgrade" "$(enabled)" enabled

echo "== an upgrade that changes the packaged configuration"
apt purge discurator-agent
dpkg -i "$work/changed.deb"
edit
apt -o Dpkg::Options::=--force-confold install "$deb" < /dev/null
expect "the package" "$(installed)" "installed $version"
kept "after the upgrade"
[ -f "$etc/config.toml.dpkg-dist" ] || fail "the new packaged config.toml isn't beside the edited one"
ok "the new config.toml is beside the edited one"
expect "config.toml.dpkg-dist" "$(owner "$etc/config.toml.dpkg-dist")" "root:discurator-agent 644"

echo "== removal, and a reinstall"
apt remove discurator-agent
expect "the package" "$(dpkg-query -W -f '${db:Status-Status}' discurator-agent)" config-files
for file in /usr/bin/discurator-agent /usr/lib/systemd/system/discurator-agent.service \
    /usr/lib/modules-load.d/discurator-agent.conf /usr/lib/sysusers.d/discurator-agent.conf; do
    [ ! -e "$file" ] || fail "$file is left after removal"
done
kept "after removal"
getent passwd discurator-agent > /dev/null || fail "removal took the user"
apt install "$deb" < /dev/null
kept "after the reinstall"
expect "the service, after the reinstall" "$(enabled)" enabled
expect "--version" "$(runuser -u discurator-agent -- discurator-agent --version)" "discurator-agent $semver"

echo "== a purge"
library=$(mktemp -d)
install -o discurator-agent -g discurator-agent -m 0664 /dev/null "$library/track.flac"
apt purge discurator-agent
if installed; then fail "dpkg still knows the package"; fi
for path in "$etc" "$state" /etc/systemd/system/multi-user.target.wants/discurator-agent.service \
    /etc/systemd/system/discurator-agent.service /var/lib/systemd/deb-systemd-helper-enabled/discurator-agent.service.dsh-also; do
    if [ -e "$path" ] || [ -L "$path" ]; then fail "$path is left after a purge"; fi
done
ok "the configuration, the state and the unit's links are gone"
# The user stays: what the agent wrote in a library is still its.
expect "a file in a library" "$(owner "$library/track.flac")" "discurator-agent:discurator-agent 664"
rm -rf "$library"
echo "PASS"

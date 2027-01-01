#!/bin/sh
# Install, upgrade and remove the agent's RPM on this Fedora or EL machine or
# container (as root), and check each step, as packaging/deb/smoke-test.sh
# does for the DEB:
# - a fresh install, with packaging/installed-test.sh, which checks the DEB's
#   too: the files, the user, the unit, and that the agent runs;
# - an upgrade from the RPMs there were for each release before #1443, which
#   keeps an edited configuration and token file, with and without a change to
#   the packaged ones, and keeps the service enabled;
# - removal, which leaves those as .rpmsave.
# Use a container: it ends with the agent removed. Nothing here runs systemd,
# so the service itself is never started (docs/agents/agent.md, The RPM, says
# how to try that).
# Usage: smoke-test.sh <rpm> <rpm-version> [<version>]
set -eu
rpm_file=$(realpath "$1")
version=$2
semver=${3:-$2}
here=$(cd "$(dirname "$0")" && pwd)
. "$here/dnf-install.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
etc=/etc/discurator-agent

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
installed() { rpm -q --qf '%{VERSION}-%{RELEASE}' discurator-agent; }
enabled() { systemctl --root=/ is-enabled discurator-agent.service 2> /dev/null || true; }
owner() { stat -c '%U:%G %a' "$1"; }

. /etc/os-release
echo "== $PRETTY_NAME, $(rpm --version)"
# A real machine has systemd, so the package's scriptlets run as they would
# there; systemd-analyze checks the unit. util-linux has runuser, and
# nss_wrapper is for installed-test.sh. rpm-build and cpio make the packages
# this one upgrades.
dnf_install --setopt=install_weak_deps=False systemd util-linux nss_wrapper-libs rpm-build cpio

echo "== the package"
expect "the package's version" "$(rpm -qp --nosignature --qf '%{VERSION}' "$rpm_file")" "$version"
release=$(rpm -qp --nosignature --qf '%{RELEASE}' "$rpm_file")
# It is for every release, so neither names one.
case "$release" in
    *[!0-9]*) fail "the package's release is \"$release\", not a plain number" ;;
esac
expect "the file's name" "$(basename "$rpm_file")" "discurator-agent-$version-$release.$(uname -m).rpm"
# The RPMs before #1443 were built for each release. This one has to upgrade
# every one of them, even one of the same version.
for old in 1.fc44 1.fc45 1.el9 1.el10 1.el10_1; do
    expect "the comparison with a build for $old" "$(rpm --eval "%{lua: print(rpm.vercmp('$release', '$old'))}")" 1
done
# The builds published before the 1.0.0-dev version were 0.0.0^dev.<n>; dnf
# must take this one as an upgrade over them.
expect "the comparison with the 0.0.0^dev builds" \
    "$(rpm --eval "%{lua: print(rpm.vercmp('$version', '0.0.0^dev.999999.g0000000'))}")" 1

# repack <version> <release>: this package, as another version of it, from
# the files in $work/tree. Its path is $work/<version>-<release>.rpm. The links
# to the debug information (.build-id) are among the files, so rpmbuild makes
# none, and it has no changelog to take a date from.
mkdir "$work/tree"
(cd "$work/tree" && rpm2cpio "$rpm_file" | cpio -idm --quiet)
query() { rpm -qp --nosignature --qf "$1" "$rpm_file"; }
repack() {
    {
        printf '%s\n' '%global debug_package %{nil}' '%global __os_install_post %{nil}' \
            '%global _build_id_links none' '%global source_date_epoch_from_changelog 0' \
            'Name: discurator-agent' "Version: $1" "Release: $2" 'Summary: An earlier one' \
            'License: MIT' 'AutoReqProv: no' '%description' 'An earlier one.' \
            '%install' "cp -a $work/tree/. %{buildroot}/"
        # A % in a scriptlet is a macro in a spec.
        for scriptlet in pre:PREIN post:POSTIN preun:PREUN postun:POSTUN; do
            printf '%%%s\n' "${scriptlet%:*}"
            query "%{${scriptlet#*:}}\n" | sed 's/%/%%/g'
        done
        echo '%files'
        query '[%{FILEMODES:octal} %{FILEUSERNAME} %{FILEGROUPNAME} %{FILEFLAGS:fflags}: %{FILENAMES}\n]' \
            | while read -r mode user group flags file; do
                permissions=${mode#"${mode%????}"}
                case "$mode" in
                    # A directory: without %dir, all that is in it too.
                    40???|040???) kind='%dir ' ;;
                    # A symlink, to the debug information: it has no mode to set.
                    12????) kind='' permissions=- ;;
                    *) kind='' ;;
                esac
                case "$flags" in *c*) kind='%config(noreplace) ' ;; esac
                echo "$kind%attr($permissions,$user,$group) $file"
            done
    } > "$work/earlier.spec"
    rpmbuild -bb --quiet --define "_topdir $work/rpmbuild" --define "_rpmdir $work/out" \
        --define "_rpmfilename $1-$2.rpm" "$work/earlier.spec"
    mv "$work/out/$1-$2.rpm" "$work/$1-$2.rpm"
}
# This release's own, as they were called: .fc44, .el9 and so on.
dist=1$(rpm --eval '%{?dist}')
repack "$version" "$dist"
echo '# An old line.' >> "$work/tree$etc/config.toml"
repack 0.0.1 "$dist"

echo "== a fresh install"
# With its documentation, which the releases' container images leave out
# (tsflags=nodocs), so that all of it is checked.
dnf_install --setopt=tsflags= "$rpm_file"
expect "the package" "$(installed)" "$version-$release"
rpm -ql discurator-agent
expect "the package's documentation" "$(rpm -qd discurator-agent)" /usr/share/doc/discurator-agent/README.md
rpm -V discurator-agent || fail "rpm -V found a difference (above)"
ok "rpm -V finds no difference"

# It goes public as it is, so nothing in it names a private host:
# neither what rpm knows of it, its scripts included, nor its files (#1383).
metadata=$(rpm -q --xml discurator-agent)
echo "$metadata" | grep -qF https://discurator.org || fail "rpm --xml doesn't give the package's URL"
if echo "$metadata" | grep -E 'd6\.fi'; then fail "the package's metadata names a private host (above)"; fi
for file in $(rpm -ql discurator-agent); do
    [ -e "$file" ] || fail "$file is missing"
    [ -f "$file" ] || continue
    if grep -qE 'd6\.fi' "$file"; then fail "$file names a private host"; fi
done
ok "the package names no private host"

expect "the service, once installed" "$(enabled)" disabled
"$here/../installed-test.sh" "$semver"

# Remove it with everything it leaves, for the next install to be a first one.
clear_out() {
    rpm -e discurator-agent
    rm -rf "$etc"
    userdel discurator-agent
}
# What an admin does: a token, a server, and the service enabled.
edit() {
    echo dsa_test > "$etc/token"
    sed -i 's|^#server = .*|server = "https://discurator.example.org"|' "$etc/config.toml"
    systemctl --root=/ enable discurator-agent.service 2> /dev/null
}
# The configuration as edit left it.
kept() {
    expect "$1, the token" "$(cat "$etc/token$2")" dsa_test
    grep -qx 'server = "https://discurator.example.org"' "$etc/config.toml$2" || fail "$1: config.toml lost its server"
    for file in config.toml token; do
        expect "$1, $file" "$(owner "$etc/$file$2")" "root:discurator-agent 640"
    done
    expect "$1, $etc" "$(owner "$etc")" "root:discurator-agent 750"
}
# upgrade_from <version>: rpm -U refuses a package that isn't newer. Fedora 45's
# also refuses one that isn't signed, which this one isn't until it's published.
upgrade_from() {
    clear_out
    rpm -U --nosignature "$work/$1-$dist.rpm"
    expect "the package" "$(installed)" "$1-$dist"
    edit
    user=$(id discurator-agent)
    rpm -U --nosignature "$rpm_file"
    expect "the package" "$(installed)" "$version-$release"
    kept "after the upgrade" ""
    expect "the user" "$(id discurator-agent)" "$user"
    expect "the service, after the upgrade" "$(enabled)" enabled
    expect "--version" "$(runuser -u discurator-agent -- discurator-agent --version)" "discurator-agent $semver"
}

echo "== an upgrade from the same version, built for this release"
upgrade_from "$version"
[ ! -e "$etc/config.toml.rpmnew" ] || fail "the upgrade left a config.toml.rpmnew, though nothing changed"

echo "== an upgrade that changes the packaged configuration"
upgrade_from 0.0.1
[ -f "$etc/config.toml.rpmnew" ] || fail "the new packaged config.toml isn't beside the edited one"
expect "config.toml.rpmnew" "$(owner "$etc/config.toml.rpmnew")" "root:discurator-agent 640"

echo "== removal"
rpm -e discurator-agent
for file in /usr/bin/discurator-agent /usr/lib/systemd/system/discurator-agent.service \
    /usr/lib/modules-load.d/discurator-agent.conf /usr/lib/sysusers.d/discurator-agent.conf \
    /etc/systemd/system/multi-user.target.wants/discurator-agent.service "$etc/config.toml" "$etc/token"; do
    if [ -e "$file" ] || [ -L "$file" ]; then fail "$file is left after removal"; fi
done
kept "after removal" .rpmsave
# The user stays: what the agent wrote in a library is still its.
getent passwd discurator-agent > /dev/null || fail "removal took the user"
echo "PASS"

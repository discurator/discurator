#!/bin/sh
# Check the agent's package, the RPM or the DEB, once it is installed on this
# machine or container (as root) and nothing in it is changed: the files and
# their permissions, the user and its groups, the unit, that the agent runs
# as its user and reports the version given (`packaging/version.sh semver`),
# and what it says of its configuration and libraries.
# packaging/rpm/smoke-test.sh and packaging/deb/smoke-test.sh run it, and
# install what it needs: systemd, util-linux (runuser, setpriv) and
# nss_wrapper.
# Usage: installed-test.sh <version>
set -eu
semver=$1

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
expect() {
    # expect <what> <actual> <expected>
    [ "$2" = "$3" ] || fail "$1 is \"$2\", expected \"$3\""
    echo "ok: $1 is \"$2\""
}

for file in /usr/bin/discurator-agent \
    /usr/lib/systemd/system/discurator-agent.service \
    /usr/lib/sysusers.d/discurator-agent.conf \
    /usr/lib/modules-load.d/discurator-agent.conf; do
    [ -f "$file" ] || fail "$file is missing"
done
expect "/etc/discurator-agent" "$(stat -c '%U:%G %a' /etc/discurator-agent)" "root:discurator-agent 750"
expect "config.toml" "$(stat -c '%U:%G %a' /etc/discurator-agent/config.toml)" "root:discurator-agent 640"
expect "token" "$(stat -c '%U:%G %a %s' /etc/discurator-agent/token)" "root:discurator-agent 640 0"

getent passwd discurator-agent || fail "no discurator-agent user"
id discurator-agent
id -nG discurator-agent | tr ' ' '\n' | grep -qx cdrom || fail "discurator-agent isn't in the cdrom group"
echo "ok: discurator-agent is in the cdrom group"

systemd-analyze verify /usr/lib/systemd/system/discurator-agent.service
echo "ok: the unit verifies"

as_agent() {
    runuser -u discurator-agent -- "$@"
}
expect "--version" "$(as_agent discurator-agent --version)" "discurator-agent $semver"

# The installed configuration leaves the server for the admin to set, and
# then the token: each is a configuration error (78) saying so.
expect_config_error() {
    # expect_config_error <message> <command...>
    message=$1
    shift
    status=0
    output=$("$@" 2>&1) || status=$?
    echo "$output"
    expect "the exit status" "$status" 78
    echo "$output" | grep -qF "$message" || fail "the error doesn't say \"$message\""
}
expect_config_error "no server: set \`server\` in /etc/discurator-agent/config.toml" \
    as_agent discurator-agent
expect_config_error "the token file /etc/discurator-agent/token is empty" \
    as_agent env DISCURATOR_AGENT_SERVER=http://127.0.0.1:9 discurator-agent

# A Media library whose group comes from a directory service (FreeIPA, LDAP,
# AD): the group isn't in /etc/group, so `usermod -aG` can't add the user to
# it, and the unit gets it with SupplementaryGroups= instead
# (docs/agents/agent.md, The service). nss_wrapper stands in for SSSD, with
# the group only in its own file. Nothing runs systemd here, so setpriv sets
# the groups and umask the drop-in and the unit would; it looks the group up
# by name through NSS, as systemd does.
# Readable by the agent's user, whose processes read the files too.
nss=$(mktemp -d)
chmod 755 "$nss"
cp /etc/passwd "$nss/passwd"
cp /etc/group "$nss/group"
# A directory service's GIDs are large (FreeIPA's start around 10^9), but
# CI's containers map only the low ones into their user namespace, so this
# takes one from there that /etc/group doesn't have.
gid=54354
if getent group "$gid" >/dev/null; then fail "GID $gid is in /etc/group"; fi
echo "smokelib:x:$gid:" >>"$nss/group"
with_nss() {
    env LD_PRELOAD=libnss_wrapper.so NSS_WRAPPER_PASSWD="$nss/passwd" \
        NSS_WRAPPER_GROUP="$nss/group" "$@"
}
if getent group smokelib >/dev/null; then fail "smokelib is in /etc/group"; fi
expect "the group nss_wrapper has" "$(with_nss getent group smokelib)" "smokelib:x:$gid:"
# A shared library: setgid, and writable by its group only.
library=$(mktemp -d)
chgrp "$gid" "$library"
chmod 2775 "$library"
# as_library <groups> <command...>: as the agent's user, in those groups
# besides its own, with the unit's umask.
as_library() {
    groups=$1
    shift
    with_nss setpriv --reuid=discurator-agent --regid=discurator-agent \
        --groups="$groups" sh -c 'umask 0002; exec "$@"' sh "$@"
}
# The write check docs/agents/agent.md gives, with setpriv for systemd-run.
expect "a file the agent's user writes in the library" \
    "$(as_library smokelib sh -c 'touch "$1/.write-test" && stat -c "%U:%G %A" "$1/.write-test" && rm "$1/.write-test"' sh "$library")" \
    "discurator-agent:smokelib -rw-rw-r--"
if as_library cdrom touch "$library/.write-test" 2>/dev/null; then
    fail "the agent's user can write in the library without its group"
fi
echo "ok: the agent's user can't write in the library without its group"

# The agent's startup check: without the group it names both ways in, by
# the group's name, and with it the root is fine. It then tries a server
# that isn't there, so timeout stops it.
agent_start() {
    as_library "$1" timeout 5 env DISCURATOR_AGENT_SERVER=http://127.0.0.1:9 \
        DISCURATOR_AGENT_TOKEN=dsa_0123456789abcdefghijklmnopqrstuvwxyzABCDEFG \
        DISCURATOR_AGENT_ALLOWED_LIBRARY_ROOTS="$library" discurator-agent 2>&1 || true
}
output=$(agent_start cdrom)
echo "$output"
for advice in "\`usermod -aG smokelib discurator-agent\` for a local group" \
    "\`SupplementaryGroups=smokelib\` with \`systemctl edit discurator-agent\`"; do
    echo "$output" | grep -qF "$advice" || fail "the startup warning doesn't say \"$advice\""
done
echo "ok: the startup warning names both ways into the group"
output=$(agent_start smokelib)
echo "$output"
echo "$output" | grep -qF "allowed library root root=$library" || fail "the agent didn't accept the library root"
if echo "$output" | grep -qF "may not write"; then fail "the agent warned about a root it can write to"; fi
echo "ok: in the group, the agent accepts the library root"
rm -rf "$nss" "$library"

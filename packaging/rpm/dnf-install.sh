# dnf_install <dnf install's arguments>: `dnf install -y -q`, again when it
# fails, up to five times over a minute or so. Fedora's mirror list and
# EPEL's mirrors don't answer now and then, for a moment (#1146). What fails
# for another reason fails the same way each time. Sourced by smoke-test.sh
# and registry-install.sh.
dnf_install() {
    dnf_attempt=1
    until dnf install -y -q "$@"; do
        if [ "$dnf_attempt" -ge 5 ]; then
            echo "FAIL: dnf couldn't install $*, tried $dnf_attempt times" >&2
            return 1
        fi
        echo "dnf install failed (try $dnf_attempt of 5), trying again in ${DNF_RETRY_SECONDS:-15} s" >&2
        sleep "${DNF_RETRY_SECONDS:-15}"
        dnf_attempt=$((dnf_attempt + 1))
    done
}

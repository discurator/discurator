# The Discurator agent, one RPM for Enterprise Linux 9 and 10 and for Fedora
# (#1443). packaging/rpm/build.sh builds it from a checkout; docs/agents/agent.md
# covers building, publishing and installing. It links only glibc (ADR 0019,
# #818), so it runs on the release it is built on and every newer one, and CI
# builds it on the oldest, EL9. Nothing here depends on where it is built, and
# no EL needs EPEL or CRB, to build it or to install it.
#
# The binary is built with the toolchain rust-toolchain.toml pins, from
# rustup's cargo on the PATH (Fedora's Rust may be older), and cargo
# downloads the crates, so this builds with rpmbuild but not offline in mock.

# Rust's own release build: no debug info to split off, and none of Fedora's
# C flags, whose LTO the linker can't use in ring's C objects.
%global debug_package %{nil}
%undefine _auto_set_build_flags

Name:           discurator-agent
# build.sh passes `packaging/version.sh rpm`.
Version:        %{?agent_version}%{!?agent_version:0.0.0}
# No %%{?dist}: it isn't for one release. 2, because the RPMs before #1443 were
# 1.fc44, 1.fc45, 1.el9 and 1.el10, which rpm sorts above a plain 1. So this one
# upgrades them even at the same version. Don't lower it.
Release:        2
Summary:        Agent for Discurator, the CD ripping tracker and media library
# The repository's licence (ADR 0015, #793). The crates built into it are
# under permissive licences (MIT, Apache-2.0, ISC, MPL-2.0 and the like).
License:        MIT
URL:            https://discurator.org
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  gcc
BuildRequires:  systemd-rpm-macros
# For %%pre.
Requires(pre):  shadow-utils

%description
The Discurator agent runs on the machines that rip CDs and hold Media
libraries. It keeps a connection to the Discurator server, reports the
machine's optical drives, rips discs with its own ripping engine, and carries out
what the server plans.

%prep
%autosetup -n %{name}-%{version}

%build
# What --version and the agent's hello report: the SemVer spelling of the
# version (`packaging/version.sh`), which build.sh passes as agent_semver.
export DISCURATOR_VERSION='%{?agent_semver}%{!?agent_semver:%{version}}'
cargo build --release --locked -p discurator-agent

%install
# CI builds into a CARGO_TARGET_DIR of its own, which it caches (#160).
install -Dpm 0755 "${CARGO_TARGET_DIR:-target}/release/discurator-agent" %{buildroot}%{_bindir}/discurator-agent
install -Dpm 0644 packaging/discurator-agent.service %{buildroot}%{_unitdir}/discurator-agent.service
install -Dpm 0644 packaging/discurator-agent.sysusers %{buildroot}%{_sysusersdir}/discurator-agent.conf
install -Dpm 0644 packaging/discurator-agent.modules-load %{buildroot}%{_modulesloaddir}/discurator-agent.conf
install -Dpm 0640 packaging/config.toml %{buildroot}%{_sysconfdir}/discurator-agent/config.toml
# Empty until the admin puts the Agent's token in it (sudoedit keeps its
# owner and mode).
install -pm 0640 /dev/null %{buildroot}%{_sysconfdir}/discurator-agent/token

# The user and group the files below belong to, which have to be there before
# the files are: EL9's rpm doesn't make them from sysusers.d files at all, and
# EL10's only afterwards (#267). Fedora's does, and then finds them here. It is
# what packaging/discurator-agent.sysusers says, written out because the macro
# for that, %%sysusers_create_compat, does nothing on Fedora.
%pre
getent group discurator-agent > /dev/null || groupadd -r discurator-agent || :
getent passwd discurator-agent > /dev/null || \
    useradd -r -g discurator-agent -d /var/lib/discurator-agent -s /usr/sbin/nologin \
        -c 'Discurator agent' discurator-agent || :
if getent group cdrom > /dev/null; then
    usermod -a -G cdrom discurator-agent || :
fi

%post
%systemd_post discurator-agent.service

%preun
%systemd_preun discurator-agent.service

%postun
%systemd_postun_with_restart discurator-agent.service

%files
%license LICENSE
%doc packaging/doc/README.md
%{_bindir}/discurator-agent
%{_unitdir}/discurator-agent.service
%{_sysusersdir}/discurator-agent.conf
%{_modulesloaddir}/discurator-agent.conf
# Readable by the agent's group, so the agent can read them, and by root.
%dir %attr(0750,root,discurator-agent) %{_sysconfdir}/discurator-agent
%config(noreplace) %attr(0640,root,discurator-agent) %{_sysconfdir}/discurator-agent/config.toml
%config(noreplace) %attr(0640,root,discurator-agent) %{_sysconfdir}/discurator-agent/token

# Fedora Server (December 2026) as a deployment target for a Rust mail-and-collaboration daemon

Research date: 2026-12-18. Method notes that apply to the whole file:
- docs.fedoraproject.org and lists.fedoraproject.org returned an Anubis bot-protection "Access Denied" page to WebFetch on every attempt (release notes, Rust packaging guidelines, the Rust mailing list thread). Content attributed to those sites below comes only from search-result snippets, which are short and may lack context. This is flagged where it matters.
- packages.fedoraproject.org, the Fedora wiki ChangeSet, Fedora Magazine, freedesktop.org man pages, and third-party coverage were fetchable.
- "Stable/testing" package versions are as read from packages.fedoraproject.org on 2026-12-15 to 12-18; they drift with updates.

## 1. Current stable release, dates, previous and next release

### Takeaway
Fedora Linux 45 is the current stable release; it shipped on 3 November 2026 after two one-week slips. Fedora 44 (released 28 April 2026) is the only other supported release, Fedora 43 went end-of-life on 2 December 2026, and Fedora 46 is planned for April 2027.

### Cited Findings
- Fedora 45 was released on Tuesday 3 November 2026; the Fedora Magazine announcement (by Aoife Moloney and Jef Spaleta) is dated 3 November 2026. — [Fedora Magazine](https://fedoramagazine.org/announcing-fedora-linux-45/)
- Early target was 20 October 2026 with contingency dates 27 October and 3 November; the first date was a NO-GO because no release-candidate media existed, the second because of open blocker bugs. — [Phoronix first NO-GO](https://phoronix.com/news/Fedora-45-First-No-Go); [Phoronix second NO-GO](https://phoronix.com/news/Fedora-45-Second-NO-GO); [Phoronix GO](https://phoronix.com/news/Fedora-45-Ships-Next-Week)
- Timeline: Beta 2026-09-15; NO-GO 2026-10-15; NO-GO 2026-10-22; RC 1.4 declared GO 2026-10-29; released 2026-11-03. — [FOSS Linux](https://www.fosslinux.com/163518/fedora-45-release-whats-new-and-how-to-upgrade.htm)
- Branched from Rawhide 2026-08-11. — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)
- Fedora 45 end of life: `/etc/os-release` on Fedora 45 declares `SUPPORT_END=2027-11-24` (search snippet of the article). A later fetch of the same article reported 2027-12-08 with a remark that early installs carried 2027-11-24 until updated. Treat the exact day as unsettled; it is "about late November / early December 2027". — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)
- Lifecycle rule: each release is maintained until about one month after the second following release; Fedora 44 until one month after Fedora 46, Fedora 45 until one month after Fedora 47. — [Fedora wiki, Release Life Cycle (user draft page)](https://fedoraproject.org/wiki/User:Jkurik/Fedora_Release_Life_Cycle); [Fedora wiki upgrade FAQ](https://fedoraproject.org/wiki/Upgrading_from_pre-release_to_final)
- Fedora 44 final was released 28 April 2026 (slipped from 14 and 21 April). — [Phoronix](https://phoronix.com/news/fedora-44-next-week)
- Fedora 44 EOL is listed as 2 June 2027 by a third-party tracker (derived from the Fedora 46 schedule; will move if Fedora 46 slips). — [endoflife.ai](https://endoflife.ai/fedora/42%20(Adams))
- Fedora 43 reached end of life on 2 December 2026 per the Fedora announce-list notice as reported by several outlets; the schedule page had shown 9 December. — [CommandLinux](https://commandlinux.com/news/fedora-linux-43-reaches-end-of-life-with-no-further-security-updates-from-december-2/); [Linux Compatible](https://www.linuxcompatible.org/story/fedora-43-reaches-end-of-life-security-updates-cease-december-2-2026/); contradicted by [Fedora Discussion thread quoting December 9](https://discussion.fedoraproject.org/t/fedora-43-support-ends-so-what/206680) and by one fetch of [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/) that gave 2026-12-16
- Fedora 46 (planned): release-notes milestone targets 13 April 2027; Phoronix says it "will debut by the end of next April". Fedora 47 (planned) milestone: 19 October 2027. — [Fedora release-notes GitLab milestone F46](https://gitlab.com/fedora/docs/fedora-linux-documentation/release-notes/-/milestones/8); [milestone F47](https://gitlab.com/fedora/docs/fedora-linux-documentation/release-notes/-/milestones/9); [Phoronix](https://phoronix.com/news/Fedora-46-Approves-RPM-v6)
- Already approved for Fedora 46 (planned, not shipped): RPM v6 package format, libvirt network filters on nftables, LMDB 1.0; a ThinLTO flag proposal was rejected. — [Phoronix](https://phoronix.com/news/Fedora-46-Approves-RPM-v6)

### Inferences
- A project starting now should target Fedora 45 as the baseline and test on Fedora 44; a Fedora 45 host gets roughly 12 more months of updates, so the project must expect to re-validate on Fedora 46 by spring 2027 and Fedora 47 by autumn 2027.
- Fedora has no LTS. If the user wants a multi-year base, the related targets are CentOS Stream / RHEL / EPEL, which this research did not cover.

### Gaps
- The official schedule page (fedorapeople.org/groups/schedule/f-45) and docs.fedoraproject.org lifecycle page were not fetched; the exact Fedora 45 EOL day conflicts between 2027-11-24 and 2027-12-08.
- The Fedora 43 EOL announcement itself (announce list) was not readable; the 2 December date rests on secondary reports.

## 2. Key component versions in Fedora 45

### Takeaway
Fedora 45 is a very current base: kernel 7.2 (7.3 arriving as an update), systemd 262, glibc 2.44, GCC 16.2, LLVM 23, OpenSSL 4.0, Rust 1.100, Podman 6.1, SQLite 3.54, Valkey 9.1, MariaDB 12.3, PostgreSQL 18. Fedora ships the same Rust version to all supported releases, so the Rust toolchain is not a differentiator between Fedora 44 and 45.

### Cited Findings
Version table (F44 column is "current updates" at the time of the source's check, November 2026):

| Component | Fedora 44 | Fedora 45 | Source |
|---|---|---|---|
| Linux kernel | 7.2.15 | 7.2.15 at release | [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/); [The Register](https://theregister.com/os-platforms/2026/11/04/fedora-45-is-finally-finished-and-fit/5307631) |
| systemd | 259.10 | 262.1 | [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/) |
| glibc | 2.43 | 2.44 | [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/); [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet) |
| GCC | 16.2.1 | 16.2.1 | same |
| binutils / gdb | 2.46 / 16.3 (F44 release notes snippet) | 2.47 / 17.2 | [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet); [F44 developer release notes snippet](https://docs.fedoraproject.org/ko/fedora/latest/release-notes/developers/) |
| LLVM | 22.1.8 | 23.1.4 | [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/) |
| OpenSSL | 3.5.9 | 4.0.3 (install media 4.0.1) | [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/) |
| OpenSSH | 10.2p1 | 10.5p1 | same |
| RPM | 6.0.2 | 6.1.0 | same |
| Python | 3.14.8 | 3.15.0 | same |
| Go | 1.26.10 | 1.27.3 | same |
| Podman | 5.8.9 | 6.1.3 | same |
| MariaDB server | 11.8.8 | 12.3.2 | same |
| MySQL server | 8.4.10 | 9.7.2 | same |
| NetworkManager | 1.56.1 | 1.58.1 | same |
| firewalld | 2.4.4 | 2.5.2 | same |
| Rust (rustc/cargo, `rust` package) | 1.100.0-1.fc44 (testing 1.100.1) | 1.100.0-1.fc45 (testing 1.100.1) | [Fedora Packages: rust](https://packages.fedoraproject.org/pkgs/rust/rust/) |
| rustls crate (`rust-rustls`) | 0.23.48 (testing 0.23.49) | 0.23.48 (testing 0.23.49) | [Fedora Packages: rust-rustls](https://packages.fedoraproject.org/pkgs/rust-rustls/rust-rustls-devel/) |
| SQLite | 3.51.2-3.fc44 | 3.54.1-2.fc45 | [Fedora Packages: sqlite](https://packages.fedoraproject.org/pkgs/sqlite/sqlite/) |
| Valkey | 9.0.8 (testing 9.0.9) | 9.1.4 (testing 9.1.5) | [Fedora Packages: valkey](https://packages.fedoraproject.org/pkgs/valkey/valkey/) |
| nftables | 1.1.6-2.fc44 | 1.1.6-4.fc45 | [Fedora Packages: nftables](https://packages.fedoraproject.org/pkgs/nftables/nftables/) |
| selinux-policy | 44.13-1.fc44 | 45.33-1.fc45 | [Fedora Packages: selinux-policy](https://packages.fedoraproject.org/pkgs/selinux-policy/selinux-policy/) |
| crypto-policies | 20251128-3.git19878fe.fc44 | 20260713-2.gitc42da77.fc45 | [Fedora Packages: crypto-policies](https://packages.fedoraproject.org/pkgs/crypto-policies/crypto-policies/) |
| Cockpit | 372-1.fc44 (testing 374) | 374-1.fc45 | [Fedora Packages: cockpit](https://packages.fedoraproject.org/pkgs/cockpit/cockpit/) |
| Postfix | 3.10.15 | 3.11.7 (testing 3.11.8) | [Fedora Packages: postfix](https://packages.fedoraproject.org/pkgs/postfix/postfix/) |
| Dovecot | 2.4.5 | 2.4.5 | [Fedora Packages: dovecot](https://packages.fedoraproject.org/pkgs/dovecot/dovecot/) |

- Rust is updated in step across all supported Fedora releases (Fedora 43, 44, 45 all at 1.100.0; earlier, 1.96.0 was pushed to F43 and F44 within days of upstream). — [Fedora Packages: rust](https://packages.fedoraproject.org/pkgs/rust/rust/); [Bugzilla 2458926](https://bugzilla.redhat.com/show_bug.cgi?id=2458926)
- Kernel: Fedora 45 shipped 7.2.15, the last release of that short-term upstream series (already upstream-EOL at release); Phoronix reports the 7.3 kernel will roll out as an update. — [The Register](https://theregister.com/os-platforms/2026/11/04/fedora-45-is-finally-finished-and-fit/5307631); [Phoronix](https://phoronix.com/news/Fedora-45-Released)
- OpenSSL: the ChangeSet lists the "OpenSSL 4.0 rebase" change with status "Not being worked on", yet the shipped packages are OpenSSL 4.0.x. — [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet); [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)
- PostgreSQL: PostgreSQL 18 is the default, with 16, 17 and 19 (beta) installable side by side. — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)
- MariaDB: default moved 11.8 to 12.3 and MySQL 8.4 to 9.7 in Fedora 45; Fedora 44 introduced versioned MariaDB packages (`mariadb11.8`) with unversioned names pointing at the default. — [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet); [Red Hat blog, Fedora 44](https://www.redhat.com/en/blog/announcing-fedora-44)
- Podman 6 removes slirp4netns, CNI, cgroups v1 and iptables support (replacements: pasta, netavark, cgroups v2, nftables); BoltDB state is migrated to SQLite automatically; network isolation is on by default; Quadlet files live in their own subdirectories. — [It's FOSS](https://itsfoss.com/news/fedora-45-features/); [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet)
- RPM 6.1 in Fedora 45 enforces signature checking by default (unsigned or unverifiable packages are rejected by `rpm` unless overridden) and blocks silent vendor changes. — [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet); [The Register](https://theregister.com/os-platforms/2026/11/04/fedora-45-is-finally-finished-and-fit/5307631)
- Other F45 system-wide changes relevant to a daemon: ptrace restricted by default for unprivileged users (status Finished); Kernel Crypto Userspace API (AF_ALG) disabled, phase 1; packaged RPM repo configs relocated from /etc to /usr; IPv6-mostly support enabled in NetworkManager by default. — [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet)
- dnf5 is the sole supported package manager. — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)

### Inferences
- Rust 1.100 on every supported Fedora means a new project can use a current MSRV and the current Rust edition without worrying about the distro toolchain, if it is ever built with Fedora's own rustc.
- OpenSSL 4.0 is a major-version jump. A Rust daemon that links system OpenSSL through `openssl-sys` needs a crate version that supports the 4.0 API; a pure-rustls build sidesteps this entirely. (Whether current `openssl`/`openssl-sys` crate releases support 4.0 was not checked.)
- RPM signature enforcement matters to anyone shipping their own RPMs outside Fedora/COPR: packages must be signed and the key imported, or installs fail by default.
- Podman 6 on cgroups v2 only, with netavark/nftables, is the container runtime to assume for any Quadlet deployment.

### Gaps
- Odd data on packages.fedoraproject.org: selinux-policy for F45 showed stable 45.33 but testing 45.23, and Cockpit F45 showed stable 374 with testing 368 (testing lower than stable). Probably stale index rows; stable values are used above.
- Exact PostgreSQL 18.x minor version in F45 not obtained (the package page fetch failed).
- DNF5 exact version, Rspamd and OpenDKIM versions were not obtained (package page fetch failed or not attempted).
- The F45 release notes pages (sysadmin, developers) could not be fetched (Anubis block), so version claims rely on the ChangeSet, package index, and a third-party hands-on article.

## 3. What changed for Fedora Server in the last two releases (F44, F45)

### Takeaway
Fedora Server itself changed little: it still installs with the GTK Anaconda, defaults to XFS on LVM, and is administered with Cockpit. The notable platform shifts are Stratis as an installer target (F45), Podman 6 with reorganized Quadlets (F45), RPM signature enforcement (F45), and Anaconda no longer creating default network profiles (F44).

### Cited Findings
- Fedora 45: Server and Everything media still use the GTK Anaconda installer (the Web UI is on Workstation and, new in F45, Atomic Desktops). — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)
- Fedora 45 Server default storage: XFS on LVM, root logical volume capped at 15 GiB, encryption off by default; Workstation defaults to Btrfs with zstd:1 compression. — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/)
- Fedora 45: Anaconda can install onto Stratis; in custom partitioning the Cockpit storage module is launched from Anaconda to build pools; Kickstart gains `autopart --type=stratis`, `stratispool`, `stratisfs`. Stratis layers XFS, LVM-style pooling and device-mapper; F45 ships Stratis 3.9.3 (F44 had 3.9.0). — [Fedora Magazine](https://fedoramagazine.org/announcing-fedora-linux-45/); [The Register](https://theregister.com/os-platforms/2026/11/04/fedora-45-is-finally-finished-and-fit/5307631); [F44 sysadmin release notes snippet](https://docs.fedoraproject.org/pt/fedora/latest/release-notes/sysadmin/)
- Fedora 45 "Server and Cloud" edition note in Red Hat's announcement: Ignition accepts Butane YAML natively at first boot, so configs need not be pre-transpiled. — [Red Hat blog](https://www.redhat.com/en/blog/announcing-fedora-45)
- Fedora 45: kmscon replaces the kernel fbcon as the default virtual console, with automatic fallback to getty/fbcon. — [It's FOSS](https://itsfoss.com/news/fedora-45-features/); [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet)
- Fedora 45: Fedora CoreOS gains zram and systemd-oomd. — [The Register (beta coverage)](https://www.theregister.com/a/5296873)
- Fedora 44: Anaconda stops creating default network profiles; PackageKit switches to the DNF5 backend; Ansible 13 / Ansible Core 2.20; Stratis 3.9.0; bootloader updates phase 1; Cloud images replace the /boot partition with a Btrfs subvolume. — [F44 ChangeSet](https://www.fedoraproject.org/wiki/Releases/44/ChangeSet); [F44 sysadmin release notes snippet](https://docs.fedoraproject.org/pt/fedora/latest/release-notes/sysadmin/); [Red Hat blog, Fedora 44](https://www.redhat.com/ko/blog/announcing-fedora-44)
- Fedora 44 coverage mentions "new sealed bootable container images" alongside Stratis storage. — [The Register](https://www.theregister.com/2026/04/29/fedora_44_countless_versions/)
- bootc base image naming, as shown in Fedora's own release notes for an earlier release: `FROM quay.io/fedora/fedora-bootc:42` in a Containerfile; Fedora maintains a "Fedora/CentOS bootc" documentation section. — [Fedora 42 sysadmin release notes snippet](https://docs.fedoraproject.org/en-US/fedora/latest/release-notes/sysadmin); [Fedora docs index](https://docs.fedoraproject.org/ko/releases/f45/)
- No Server-edition-specific, Cockpit, SELinux, systemd or crypto-policies change appears in the Fedora 45 ChangeSet. — [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet)

### Inferences
- The deployment target is stable in shape: XFS/LVM root, SELinux enforcing, firewalld on nftables, Cockpit for web admin. Nothing in F44/F45 forces a design change for a daemon.
- The 15 GiB root cap on a default Server install means mail spool and collaboration data under /var/lib will fill the root LV quickly; installation docs for the new server should tell admins to extend the LV or mount dedicated storage.
- Image mode (bootc) is a plausible second delivery channel: a derived image `FROM quay.io/fedora/fedora-bootc:45` that bakes in the daemon. The `:45` tag was not verified.

### Gaps
- Fedora Server working-group documentation (docs.fedoraproject.org/en-US/fedora-server/) could not be fetched, so nothing here confirms the current state of Fedora Server "roles", the Server-provided Quadlet/container service guides, or Server-specific Cockpit modules shipped by default.
- No source was found describing an official Fedora Server bootc/image-mode edition as of F45; status unknown.
- The exact new Quadlet directory layout in Podman 6 was not found (source only says files "live in their own subdirectories").

## 4. Packaging a Rust application for Fedora

### Takeaway
Official Fedora packaging wants each crate as its own `rust-<crate>` package built with rust2rpm and cargo-rpm-macros; vendoring is allowed but is described as a last resort. For a new project with a large dependency tree, COPR (vendored build), a container image, or a Podman Quadlet is far more realistic than entering the official repositories; Stalwart, the closest existing Rust mail server, is distributed that way.

### Cited Findings
- Three kinds of Rust projects are recognized (crates published on crates.io; single-crate applications not on crates.io; multi-crate workspace projects), and rust2rpm generates compliant spec files from cargo/crate metadata. rust2rpm now lives at codeberg.org/rust2rpm/rust2rpm. — [Fedora Rust Packaging Guidelines (search snippet, Spanish mirror)](https://docs.fedoraproject.org/es/packaging-guidelines/Rust); [FOSDEM 2026 slides, Fabio Valentini](https://fosdem.org/2026/events/attachments/HZFHZV-distributing-rust-in-rpms-for-fun-and-profit/slides/267551/fosdem-20_p5hgcm9.pdf)
- Guideline wording: building exclusively from vendored dependencies, using a tarball generated with `cargo vendor`, "SHOULD only be a last resort". — [Fedora Rust Packaging Guidelines (wiki redirect snippet)](https://www.fedoraproject.org/wiki/Packaging:Rust)
- Support for vendored builds was added in version 25 of cargo-rpm-macros and rust2rpm; `%cargo_prep` accepts `-v $VENDOR` (path to the vendored crates directory). — [Fedora Rust Packaging Guidelines (snippet)](https://docs.fedoraproject.org/fa/packaging-guidelines/Rust/); [(snippet, Spanish mirror)](https://docs.fedoraproject.org/es/packaging-guidelines/Rust)
- With vendoring, an RPM generator parses a vendor manifest and emits virtual Provides for every bundled crate (used to assess security impact); packages built with vendored dependencies MUST NOT provide a Rust library interface (`-devel` subpackages). — [Fedora Rust Packaging Guidelines (snippet)](https://docs.fedoraproject.org/fil/packaging-guidelines/Rust/)
- Rust SIG position (Fabio Valentini): where it is reasonably possible to build without vendored dependencies, packages must not be built vendored; this is a general Fedora bundling rule, and it differs from downstreams such as Amazon Linux and RHEL/CentOS. — [Fedora devel list](https://lists.fedoraproject.org/archives/list/devel@lists.fedoraproject.org/thread/BIDRSE72WRGNCB7BY3JJFDWQ5UQZG53K/)
- Vendored packages still must state the license of every statically linked dependency in the License tag. — [rust2rpm issue 139](https://pagure.io/fedora-rust/rust2rpm/issue/139)
- Rationale given by the Rust SIG for crate-per-package: audit once per crate version rather than per vendored copy, test coverage for library crates, and decoupled security updates for C libraries. — [FOSDEM 2026 talk abstract](https://archive.fosdem.org/2026/schedule/event/HZFHZV-distributing-rust-in-rpms-for-fun-and-profit/)
- Real-world cost: bpfman, a Rust project, was intended for Fedora 40 but only landed in Fedora 42 because of dependency packaging. — [FOSDEM 2025 slides](https://fosdem.org/2025/events/attachments/fosdem-2025-5570-rust-rpms-and-the-fine-art-of-dependency-bundling/slides/237286/Rust_RPM_zx58Cgq.pdf)
- LWN's 2022 coverage records Fedora developers arguing some Rust applications may be effectively "unpackagable" under the crate-per-package model. — [LWN](https://lwn.net/Articles/912202)
- Fedora 45 adopts PURL metadata: crate packages now carry Provides such as `purl(pkg:cargo/libcst@1.9.0)`. — [Fedora Packages: rust-libcst](https://packages.fedoraproject.org/pkgs/rust-libcst/rust-libcst-devel/fedora-45.html); [Category:ChangeAcceptedF45](https://fedoraproject.org/wiki/Category:ChangeAcceptedF45)
- Precedent, Stalwart (Rust mail and collaboration server: JMAP, IMAP, POP3, SMTP, CalDAV, CardDAV, WebDAV): no official Fedora package was found; a community COPR (`antedebaas/stalwart`) builds it for Fedora 42, 43, 44, rawhide and ELN (stalwart 0.16.6 / 0.16.7 builds dated May 2026, binary RPM about 27 MB). Its spec builds with cargo into `target/release`, installs a systemd unit and `/etc/stalwart/config.toml`, and declares `Requires: openssl` and `systemd`. — [COPR package index](https://console.redhat.com/api/pulp-content/public-copr/antedebaas/stalwart/fedora-44-x86_64/Packages/s/); [COPR spec file](https://copr-be.cloud.fedoraproject.org/results/antedebaas/EpicGreen/srpm-builds/09666390/stalwart-mail.spec); [Stalwart forum](https://support.stalw.art/t/rpm-copr-repository/537)

### Inferences
- Recommended path for a new project, in order of realism: (1) OCI container image plus a Quadlet `.container` unit, (2) a COPR repository with a vendored-dependency RPM that still follows Fedora conventions (systemd unit, sysusers.d, tmpfiles.d, firewalld service XML, SELinux module), (3) official Fedora review only once the dependency tree is mostly already packaged. A server using tokio, hyper/axum, rustls, a database client, and mail-protocol crates will have several hundred transitive crates; many are in Fedora already but version skew is the usual blocker.
- Writing the spec to be guideline-shaped from day one (`%cargo_prep -v vendor`, `%cargo_build`, `%cargo_install`, `%cargo_license_summary`, `%cargo_vendor_manifest`) keeps the door open to later official inclusion. These macro names are from the researcher's prior knowledge of cargo-rpm-macros and were not re-verified this session because the guideline page was blocked.
- COPR network access during builds is off by default, which is why a `cargo vendor` tarball as a second Source is the normal COPR pattern (prior knowledge, not verified this session).

### Gaps
- The full Rust Packaging Guidelines page could not be fetched (Anubis); only snippets were available. Exact current macro list, ExclusiveArch rule, compiler-flag handling, and the minimum cargo-rpm-macros version in F45 are unverified.
- Whether Stalwart is in the official Fedora repositories was checked only by search; no official package surfaced, but src.fedoraproject.org was not queried directly.
- No authoritative Fedora statement was found recommending COPR versus container versus Quadlet for new third-party server software; the ranking above is the researcher's judgment.

## 5. systemd practice for a network daemon on Fedora 45 (systemd 262)

### Takeaway
Fedora 45's systemd 262 supports everything a hardened unprivileged mail/web daemon needs: dynamic or static service users, read-only system views, state directories, ambient capabilities for low ports, and encrypted credentials. One version-specific caveat: from systemd 262, encrypted credentials are pinned to the TPM2 SRK and are not compatible with earlier versions.

### Cited Findings
- `DynamicUser=` allocates a UID/GID from 61184 to 65519 at start and releases it at stop; it implies `RemoveIPC=`, `NoNewPrivileges=`, `RestrictSUIDSGID=`, `ProtectSystem=strict` and `ProtectHome=read-only`. UIDs are recycled, so files left outside managed directories can end up owned by another unit; it does not combine with D-Bus policy. — [systemd.exec(5), v262](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
- `ProtectSystem=`: `true` makes /usr, /boot, /efi read-only; `full` adds /etc; `strict` makes the whole hierarchy read-only except /dev, /proc, /sys, with `ReadWritePaths=` exceptions. — [systemd.exec(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
- `ProtectHome=`: `true` hides /home, /root, /run/user; `read-only` and `tmpfs` variants exist. — [systemd.exec(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
- `StateDirectory=` creates directories under /var/lib, exports `$STATE_DIRECTORY`, persists after stop, default mode 0755; `StateDirectoryQuota=` exists since v258 and needs project quotas on the filesystem. — [systemd.exec(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
- `CapabilityBoundingSet=` restricts the bounding set (a `~` prefix inverts); `AmbientCapabilities=` grants capabilities to a non-root service process; `NoNewPrivileges=` blocks privilege gain through execve. — [systemd.exec(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
- `SELinuxContext=` overrides the automatic domain transition but policy must still permit it. — [systemd.exec(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
- `systemd-creds encrypt`/`decrypt` use AES256-GCM with the credential name embedded; keys come from the host secret `/var/lib/systemd/credential.secret` (root-only), the TPM2, or both (`host+tpm2` is the default when a TPM2 is present and /var/lib/systemd is persistent). Services consume them through `LoadCredentialEncrypted=` (file) or `SetCredentialEncrypted=` (inline), reading decrypted files from `$CREDENTIALS_DIRECTORY`; plaintext variants are `LoadCredential=`, `SetCredential=`, `ImportCredential=`. `--not-after=` sets an expiry. — [systemd-creds(1)](https://www.freedesktop.org/software/systemd/man/latest/systemd-creds.html)
- From v262, encrypted credentials are pinned to the TPM2 SRK and are incompatible with earlier systemd versions. — [systemd-creds(1)](https://www.freedesktop.org/software/systemd/man/latest/systemd-creds.html)
- Fedora packages the `libsystemd` Rust crate (`rust-libsystemd` 0.7.2-4.fc45), which covers sd_notify and socket-activation file descriptors. — [Fedora Packages: rust-libsystemd](https://packages.fedoraproject.org/pkgs/rust-libsystemd/rust-libsystemd+default-devel/fedora-rawhide.html)

### Inferences
The following are standard systemd/Fedora practice from the researcher's prior knowledge. The relevant man pages (systemd.service, systemd.socket, sysusers.d, tmpfiles.d) were not fetched this session, so treat as well-established but unverified here:
- Use `Type=notify` (or `notify-reload`) with `sd_notify(READY=1)` once all listeners are bound, plus `WatchdogSec=` if the daemon pings the watchdog. The `sd-notify` or `libsystemd` crates do this without linking libsystemd.
- Two ways to bind 25/143/443/587/993 without root: (a) `AmbientCapabilities=CAP_NET_BIND_SERVICE` with `CapabilityBoundingSet=CAP_NET_BIND_SERVICE` and a non-root `User=`; or (b) socket activation, where `.socket` units own the listening ports and pass file descriptors, letting the service run with an empty capability set. Option (b) also gives zero-downtime restarts for accept queues; a single `.socket` unit can carry several `ListenStream=` lines, and the daemon distinguishes them by `FileDescriptorName=`.
- For a mail store, a static system user declared in `sysusers.d` is usually preferable to `DynamicUser=yes`, because stable UID ownership of a large mailbox tree simplifies backup/restore and SELinux labeling. Fedora packaging since F42 generates users from sysusers.d files declaratively.
- A reasonable hardening baseline: `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes`, `PrivateDevices=yes`, `NoNewPrivileges=yes`, `ProtectKernelTunables/Modules/Logs=yes`, `ProtectControlGroups=yes`, `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `RestrictNamespaces=yes`, `LockPersonality=yes`, `MemoryDenyWriteExecute=yes`, `SystemCallFilter=@system-service`, `SystemCallArchitectures=native`, with `StateDirectory=`, `CacheDirectory=`, `LogsDirectory=`, `RuntimeDirectory=`, `ConfigurationDirectory=`. `systemd-analyze security <unit>` scores the result.
- Log to stdout/stderr (or the journal's native protocol for structured fields) and let journald handle retention; no log files or logrotate needed.
- Store DKIM private keys, database passwords, and TLS private keys as systemd credentials rather than world-readable config. Given the v262 TPM2-SRK pinning, credentials encrypted on Fedora 45 should not be expected to decrypt on Fedora 44 (systemd 259) hosts.
- F45's default ptrace restriction and AF_ALG disablement do not affect a normal Rust network daemon (rustls with ring/aws-lc does not use AF_ALG).

### Gaps
- The systemd.exec page was truncated before the credentials, `SystemCallFilter=`, `RestrictAddressFamilies=` and `PrivateTmp=` semantics sections; those directives are described from prior knowledge.
- The "latest" upstream man pages were at v262 (systemd.exec) and v263 (systemd-creds) when fetched; Fedora 45 ships 262.1, so any v263-only behavior on the systemd-creds page may not apply.
- No Fedora-specific document on daemon hardening defaults (e.g., Fedora's past "systemd security hardening" change proposals) was retrieved.

## 6. SELinux requirements for a new daemon

### Takeaway
No Fedora 45 change alters SELinux expectations: Fedora runs the targeted policy in enforcing mode (selinux-policy 45.33). Nothing fetched this session documents the exact steps for a new daemon, so the specifics below are prior knowledge and should be validated on a real Fedora 45 host.

### Cited Findings
- Fedora 45 ships selinux-policy 45.33-1.fc45; Fedora 44 ships 44.13-1.fc44. — [Fedora Packages: selinux-policy](https://packages.fedoraproject.org/pkgs/selinux-policy/selinux-policy/)
- No SELinux-specific change is listed in the Fedora 45 ChangeSet. — [F45 ChangeSet](https://fedoraproject.org/wiki/Releases/45/ChangeSet)
- New systemd features do produce AVC denials until policy catches up: the systemd 260-rc1 update in Rawhide logged `avc: denied { create } ... scontext=system_u:system_r:init_t:s0` and needed a policy adjustment. — [Bodhi FEDORA-2026-f5293aa6a6](https://bodhi.fedoraproject.org/updates/FEDORA-2026-f5293aa6a6)
- systemd's `SELinuxContext=` can set a unit's context, but only if policy allows the transition. — [systemd.exec(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)

### Inferences
Prior knowledge, not verified this session:
- A third-party binary installed under /usr/bin or /usr/local/bin and started by systemd, with no policy module, runs in `unconfined_service_t`: it works, but SELinux gives no confinement. This is the usual state of COPR-delivered daemons and is acceptable for a first release when combined with systemd sandboxing.
- Proper confinement means shipping a custom policy module (`.te`, `.fc`, `.if`) in a `-selinux` subpackage following Fedora's SELinux independent-policy packaging pattern: a domain type (e.g., `wavehula_t`), an exec type for the binary, file types for /var/lib state, /etc config and /run sockets, and rules allowing binding to the needed port types. `sepolicy generate --init` scaffolds this; `audit2allow` refines it.
- Standard ports are already labeled in the base policy: 25/465/587 as `smtp_port_t`, 143/993 as `pop_port_t` (IMAP shares the POP type), 80/443 as `http_port_t`, 4190 as `sieve_port_t`. A custom domain needs `allow ... name_bind` on those types; non-standard ports need `semanage port -a -t <type> -p tcp <port>`.
- Non-default data locations need `semanage fcontext -a` plus `restorecon`; using `StateDirectory=` under /var/lib with a policy-declared file type avoids admin-side relabeling.
- Running in a Podman container (Quadlet) places the process in `container_t` with per-container MCS categories, which gives meaningful SELinux confinement with zero custom policy; volumes need `:Z`/`:z` relabeling. This is the lowest-effort way to be "confined" on Fedora.

### Gaps
- Fedora SELinux documentation and the packaging guideline for independent SELinux policy modules could not be fetched (docs.fedoraproject.org blocked); the port type names and workflow above are unverified against selinux-policy 45.33.
- Whether Fedora 45's policy has any domain that a JMAP/WebSocket collaboration server could reuse was not investigated.

## 7. firewalld service definitions and crypto-policies versus the Rust TLS stack

### Takeaway
firewalld 2.5 on nftables is the default firewall, and stock service definitions cover all the needed mail and web ports. Crypto-policies is the bigger design point: Fedora's guideline says applications must respect system-wide policy, but rustls does not read crypto-policies, so a rustls-based daemon is outside the mechanism and an OpenSSL-linked one (OpenSSL 4.0 in F45) is inside it.

### Cited Findings
- Fedora 45 ships firewalld 2.5.2 and nftables 1.1.6. — [ComputingForGeeks](https://computingforgeeks.com/what-is-new-in-fedora-45/); [Fedora Packages: nftables](https://packages.fedoraproject.org/pkgs/nftables/nftables/)
- Podman 6 drops iptables in favor of nftables, and Fedora 46 plans libvirt network filters on nftables, so the whole stack is nftables-native. — [It's FOSS](https://itsfoss.com/news/fedora-45-features/); [Phoronix](https://phoronix.com/news/Fedora-46-Approves-RPM-v6)
- Fedora policy: "all packages in Fedora are required to respect the system-wide cryptographic policies"; policies are managed with `update-crypto-policies --show/--set`, with named levels (DEFAULT, LEGACY, FUTURE, FIPS) and sub-policies appended with a colon (e.g., `DEFAULT:AD-SUPPORT`). Fedora is not FIPS certified. — [Fedora docs, Cryptographic Policies (snippet)](https://docs.fedoraproject.org/gl/security/cryptography/policies/); [Red Hat blog](https://www.redhat.com/en/blog/legacy-cryptography-fedora-36-and-red-hat-enterprise-linux-9)
- Packaging guideline: new crypto libraries must comply with system-wide crypto policies to enter Fedora unless FESCo grants an exception; applications using other cryptographic libraries (beyond the supported back-ends such as OpenSSL, GnuTLS, NSS) "do not adhere to the system wide crypto policies". — [Fedora Packaging Guidelines, Crypto Policies (snippets)](https://docs.fedoraproject.org/hy/packaging-guidelines/CryptoPolicies/); [(Hindi mirror snippet)](https://docs.fedoraproject.org/hi/packaging-guidelines/CryptoPolicies/)
- Rust SIG (September 2025 list thread): rustls must be supported in Fedora because several packaged applications hard-require it (ntpd-rs, cargo-deny, rbw, routinator, rustup, selenium-manager, uv) and quinn, the only HTTP/3 library for Rust in Fedora, requires rustls. Since rustls 0.23 the default backend is aws-lc-rs; Fedora was patching rustls back to ring because aws-lc dependencies were not yet packaged, and the thread proposes moving to aws-lc-rs and working toward dropping `rust-ring`. rustls 0.23+ has an API for external crypto providers, and an OpenSSL-libcrypto-based provider exists as a third-party option. — [Fedora Rust list (search snippets)](https://lists.fedoraproject.org/archives/list/rust@lists.fedoraproject.org/thread/FQGWNIFKIUEMWIIOE5H3TXAWRF4LK5ZX/); [list archive, Sept 2025](https://lists.fedorahosted.org/archives/list/rust@lists.fedoraproject.org/2025/9/)
- Fedora 45 packages rustls 0.23.48 (0.23.49 in testing). — [Fedora Packages: rust-rustls](https://packages.fedoraproject.org/pkgs/rust-rustls/rust-rustls-devel/)
- crypto-policies in F45 is build 20260713-2.gitc42da77. — [Fedora Packages: crypto-policies](https://packages.fedoraproject.org/pkgs/crypto-policies/crypto-policies/)

### Inferences
- Prior knowledge (not fetched): firewalld ships service XML for `http`, `https`, `smtp` (25), `smtps` (465), `smtp-submission` (587), `imap` (143), `imaps` (993), `pop3`, `pop3s`, `managesieve`. An admin opens them with `firewall-cmd --permanent --add-service=<name>` and `--reload`. A package can drop its own `/usr/lib/firewalld/services/<name>.xml` bundling all its ports into one named service; admins override in /etc/firewalld/services. Fedora Server's default zone (`FedoraServer`) allows ssh, cockpit and dhcpv6-client only, so every mail/web port must be opened explicitly. Packages must not open ports automatically.
- rustls has no crypto-policies back-end: there is no `/etc/crypto-policies/back-ends/rustls.config`, so `update-crypto-policies --set FUTURE` or `FIPS` will not change a rustls daemon's behavior. In practice rustls defaults (TLS 1.2 and 1.3 only, AEAD suites only, no SHA-1 signatures) are at least as strict as Fedora's DEFAULT level, so the gap is about administrative control and auditability, not about weak defaults. This statement is from prior knowledge of rustls and crypto-policies; no source this session states it directly, though the guideline snippet about "other cryptographic libraries" supports it.
- Design options: (a) rustls with aws-lc-rs (upstream default; aws-lc has a FIPS-validated variant) and expose minimum TLS version and cipher choices in the daemon's own config, documenting that it does not follow crypto-policies; (b) rustls with an OpenSSL-backed crypto provider, which uses system libcrypto but still does not make rustls's protocol-level choices follow policy; (c) `openssl`/`native-tls` crates against system OpenSSL 4.0, which honors crypto-policies automatically via the system openssl config and suits official Fedora inclusion best. Option (a) is the pragmatic choice for a COPR/container-delivered project; option (c) matters only if official Fedora packaging or FIPS-mode alignment is a goal.
- SMTP interoperability caveat: opportunistic TLS with old MTAs sometimes needs TLS 1.0/1.1 or legacy suites, which neither rustls nor Fedora DEFAULT policy allows. A rustls-only MTA will fall back to plaintext or fail with such peers; this is a product decision to record.

### Gaps
- No primary source was retrieved that states outright whether rustls honors crypto-policies or whether Fedora has granted rustls a FESCo exception; the Rust list thread was blocked and only snippets were read. The outcome of the ring to aws-lc-rs migration in Fedora 45 is unknown.
- firewalld service names and the FedoraServer zone defaults were not verified against firewalld 2.5.2.
- The current DEFAULT policy's exact minimums in the 20260713 build (TLS floor, RSA size, post-quantum key-exchange settings) were not retrieved.
- Whether the Rust `openssl`/`openssl-sys` crates in Fedora 45 already build against OpenSSL 4.0 was not checked.

## 8. Mail software Fedora ships, and TLS certificate tooling

### Takeaway
Fedora 45 carries the classic stack the new server would replace or sit beside: Postfix 3.11 and Dovecot 2.4 are confirmed in the repositories. Stalwart, the all-in-one Rust competitor, is not an official Fedora package and is available only through a community COPR.

### Cited Findings
- Postfix: 3.11.7-1.fc45 (3.11.8 in testing); Fedora 44 has 3.10.15. — [Fedora Packages: postfix](https://packages.fedoraproject.org/pkgs/postfix/postfix/)
- Dovecot: 2.4.5-1 on Fedora 44, 45 and Rawhide. — [Fedora Packages: dovecot](https://packages.fedoraproject.org/pkgs/dovecot/dovecot/)
- Stalwart: community COPR `antedebaas/stalwart` with builds for Fedora 42/43/44/rawhide/ELN (0.16.x, May 2026); described in its spec as a mail and collaboration server with JMAP, IMAP4rev2/rev1, POP3, SMTP with built-in DMARC/DKIM/SPF/ARC, CalDAV/CardDAV, WebDAV, and built-in spam filtering; license `AGPL-3.0-only OR LicenseRef-SEL`. — [COPR spec](https://copr-be.cloud.fedoraproject.org/results/antedebaas/EpicGreen/srpm-builds/09666390/stalwart-mail.spec); [COPR index](https://console.redhat.com/api/pulp-content/public-copr/antedebaas/stalwart/fedora-43-x86_64/Packages/s/); [Stalwart forum](https://support.stalw.art/t/rpm-copr-repository/537)
- Stalwart upstream also distributes via Snap, where the stable channel shows version 1.0.3 (the Snap page was updated in November 2026), which suggests Stalwart reached 1.0 during 2026 while the COPR builds seen were 0.16.x from May. — [Snapcraft](https://snapcraft.io/stalwart.md)
- Fedora packages Rust network daemons that depend on rustls, such as ntpd-rs and routinator, showing precedent for Rust daemons in the official repositories. — [Fedora Rust list (snippet)](https://lists.fedoraproject.org/archives/list/rust@lists.fedoraproject.org/thread/FQGWNIFKIUEMWIIOE5H3TXAWRF4LK5ZX/)
- Fedora 45 retires NetworkManager-vpnc and NetworkManager-fortisslvpn (not mail-related, but the only package retirements called out in the announcement). — [Fedora Magazine](https://fedoramagazine.org/announcing-fedora-linux-45/)

### Inferences
Prior knowledge, not verified against Fedora 45 this session:
- Fedora also packages OpenDKIM, OpenDMARC, Rspamd, SpamAssassin, ClamAV, Cyrus IMAP, Exim, Sendmail and pigeonhole (Dovecot Sieve). A new all-in-one server would either replace Postfix+Dovecot outright or interoperate through standard seams: LMTP delivery, the milter protocol (so Rspamd/OpenDKIM can be reused), Dovecot SASL, and Sieve/ManageSieve.
- Fedora Server does not install an MTA by default, so port 25 is normally free; if Postfix is present, the new daemon and Postfix conflict on 25/587 and the package should declare that or document `systemctl disable --now postfix`.
- Dovecot 2.4 has a configuration format incompatible with 2.3; migration tooling from an existing Dovecot store should target 2.4-style Maildir/mdbox layouts.
- Certificate tooling in Fedora: `certbot` (with nginx/apache/DNS plugins) is packaged and is the common ACME client; `certmonger` handles FreeIPA/local CA enrollment; Cockpit generates a self-signed certificate under /etc/cockpit/ws-certs.d and can use an admin-supplied one. Fedora 41+ also packages alternatives such as `lego` and `acme-tiny`; `caddy` is packaged with built-in ACME.
- For a Rust daemon the cleanest options are built-in ACME (TLS-ALPN-01 or HTTP-01 via crates such as `rustls-acme` or `instant-acme`), as Stalwart and Caddy do, or loading certbot-managed PEM files through `LoadCredential=` with a certbot deploy hook that runs `systemctl reload`. Built-in ACME fits a `ProtectSystem=strict` unit if certificates are kept under `StateDirectory=`. Mail additionally benefits from DNS-01 (wildcards, hosts without port 80) and from publishing DANE/TLSA and MTA-STS, which need stable keys across renewals.

### Gaps
- Versions and presence of OpenDKIM, OpenDMARC, Rspamd, Cyrus, Exim, certbot and certmonger in Fedora 45 were not confirmed (the Rspamd package page fetch failed; others were not attempted within the tool budget).
- Whether Stalwart 1.0.x has an updated COPR or any official Fedora review request was not determined.
- No source was found on a Cockpit certificate-management module beyond prior knowledge of Cockpit's own web certificate handling.

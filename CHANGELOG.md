# Changelog

All notable changes to Discurator. Versions follow [Semantic Versioning](https://semver.org);
each release's entry is written by `scripts/release.py prepare` from the issues it closes.

## Unreleased

## 1.10.0 - 2027-01-01

The first public release. Discurator keeps track of a CD collection and the music files ripped from it, on a server of your own, and can rip the CDs itself. If you're new here, start with the guide: https://docs.discurator.org/

What's new since 1.9, which wasn't public: an identity provider is now optional. Users can sign in with a password, and with a code from an authenticator app if they like, and Administrators manage them in the web app. The Agent comes as packages for Debian and Ubuntu too. And most lists can now be filtered and sorted.

### Before you upgrade

This is for a server that runs 1.9 already.

- **Back up the database first.** Thirteen migrations run as the server starts, and they only go forward: going back to 1.9 means restoring that backup ("Upgrading" in the guide).
- **There's nothing you have to change.** A server with an identity provider goes on signing everyone in through it, and passwords stay off until you turn them on. To use the new settings ("Settings", below), take the new `compose.yaml` and `env.example`, since `compose.yaml` is what passes them to the server.
- **A few Accurate Rips may become Suspect.** The server judges every recorded Rip again, by a stricter rule (under "Fixed"). No file is moved or changed.
- **Upgrade the Agents too, after the server.** 1.9 Agents keep working, but some of the fixes below are in the Agent.

### Added

- **Sign in with a username and password.** Without an identity provider this is now how it works, and there's nothing to set up. With one, `DISCURATOR_PASSWORD_SIGN_IN=true` allows both, which is also a way in when the provider is down. It's the same User either way. The guide ("Signing in") has it all, turning a provider on or off later included.
  - **The first User.** A new server writes a one-time Setup code to its log. Whoever has it makes the first Administrator, in the browser.
  - **Two-factor.** Each User can turn on a six-digit code from an authenticator app, in **Settings › Security**. There are no recovery codes: an Administrator resets it for someone who lost their phone.
  - **Security.** The same page changes your password, and connects your User to the identity provider, so that you can sign in either way.
  - **Guessing is slowed down.** After five wrong passwords, a username has to wait before the next try. If you name your reverse proxy in `DISCURATOR_TRUSTED_PROXIES`, the server counts them for each address as well.
- **Settings › Users.** An Administrator adds Users, gives them a Temporary password, makes them Administrators, disables them at once, and deletes those made by mistake. The server's command line does the same when nobody can sign in.
- **User groups.** Share a Collection with "Family" instead of with each User. A User group's members are added by hand, or come from a group at the identity provider.
- **Give a Collection to another User,** in the Collection's Settings tab. The question before it says who can do what afterwards.
- **The Agent on Debian and Ubuntu,** as a package for Debian 12 and 13, and Ubuntu 22.04, 24.04 and 26.04.
- **Signed package repositories.** A small package, `discurator-release`, sets up the right one and keeps its key up to date. For Fedora and Enterprise Linux, one RPM now serves every release. The key's fingerprint is `8E91 04DC CF7A 3CFB 883B  36F9 AA57 3B5B CE9D E689`.
- **Plain HTTP on a home network.** For a server without HTTPS at home, `DISCURATOR_ALLOW_PLAIN_HTTP=true` lets Users sign in over plain HTTP. It's off by default, because anyone on that network can then read passwords. The guide says what it costs ("The reverse proxy").
- **More to filter and sort by, on more lists:**
  - **The filter field finds more.** On Releases and Copies it finds Labels and Genres, and on Copies the Location, the Collection and the notes too. On Suggested links and Found albums it finds whatever the rows show.
  - **Lists that had no filter field have one:** Jobs, Bulk jobs, Transfers, Recent Changes, Suggested Copies and a Location's Copies.
  - **Every column with one value sorts** on Copies, Releases, Artists and Holdings. Jobs, Bulk jobs, Transfers and Recent Changes sort by time.
  - **The Columns menu** is on Recent Changes, Suggested Copies, Suggested links and Found albums as well.
- **Delete several at once.** Tick Copies, Releases or Artists in their lists. The question says first which of them can't be deleted, and why. Like any change, it can be undone from the history.
- **Bring back a dismissed suggested merge,** in the new Dismissed view.
- **Choose how Users are named:** by full name, username or both, in **Settings › Preferences**.
- **A faster first page.** The web app's files are sent compressed, a third of what they were.
- **Clearer words and icons:**
  - A Rip's status on a cover has the badge's own shape: a check for Accurate, an "i" for Secure and an × for Suspect.
  - Each icon has one meaning, and every card and every section in Settings has one.
  - Who may see and change a Collection is said in plainer words: No access, Can view, Can edit.
  - Every question has **Cancel**, and the role is called Administrator everywhere. The Media library pages use the same terms throughout, and so do the server's messages.
  - Kumimono, the shared UI kit, is now 0.11.0.
- **Settings.** Four new ones in `.env`, all optional: `DISCURATOR_PASSWORD_SIGN_IN`, `DISCURATOR_TRUSTED_PROXIES`, `DISCURATOR_ALLOW_PLAIN_HTTP`, and `DISCURATOR_OIDC_DISPLAY_NAME`, which is what the sign-in page calls your provider. The `DISCURATOR_OIDC_*` ones are optional now too.
- **REST API.** Nothing is removed or deprecated. `GET /api/version` lists fourteen new capabilities:
  - `password_sign_in`: `GET /api/auth/options` says how Users can sign in, and `POST /api/auth/password`, `POST /api/auth/setup` and `PUT /api/me/password` do it.
  - `two_factor`: `/api/me/two-factor`, and `code` in `POST /api/auth/password`.
  - `connect_identity_provider`: `POST` and `DELETE /api/me/identity-provider`.
  - `manage_users`: `GET /api/users/managed`, `POST /api/users`, `/api/users/{id}` and what's under it, and `PATCH /api/me`.
  - `user_groups` and `user_group_provider_members`: `/api/user-groups`, `user_group_grants` in a Collection's sharing, and `GET /api/identity-provider/groups`.
  - `user_names`: `user_names` in `/api/me/preferences`, and `username` wherever a User is named.
  - `delete_several`: `POST /api/copies/delete` and `POST /api/releases/delete`, with `dry_run`, which deleting Artists takes now too.
  - `dismissed_suggested_merges`: `dismissed` on `GET /api/suggested-merges`, and `POST /api/suggested-merges/{id}/undismiss`.
  - `work_list_filters`, `review_list_filters`, `change_set_search`, `suggested_copy_filters` and `column_sorts`: new filters, and more to sort by, on the lists.
  - Also new: each Track's `verdict` in a Rip's `verification.tracks`, and `location_id` on `GET /api/copies/summary`.

### Fixed

- **One crafted request could stop the server.** Any signed-in User could send it. It's refused now.
- **A Track isn't Accurate on one weak match any more.** It was, even when its passes differed and the other database had it with other checksums. With only one or two rips matching, such a Track is Suspect, and so is its Rip.
- **Copying between Agents, and Mirrors:**
  - Stopping a Job or pausing a Mirror takes about two seconds, also in the middle of a large file on a slow line.
  - A stopped Transfer no longer leaves a half-fetched file in the Media library, and those left by earlier ones are removed.
  - A Mirror repairs a damaged copy as soon as the library's own file changes. It waited for the next verify, for up to a month.
  - A verify goes on past a file that the disk can't read, so the album's other files are checked too.
  - When something is in the way of an album's folder, the message always says what.
- **Changing only the case of an Artist's name** now renames their folder on a disk that ignores case, also when it holds several albums.
- **What you just saved stays on the page.** A list's columns and rows per page, the theme or a Medium's Format could go back to the old value until the page was loaded again.
- **The API's description** defines every type it names.

### Maintenance

- The guide covers a server without an identity provider and an Agent on Debian and Ubuntu, in the same words as the app.
- Everything Discurator is built from is up to date, and was checked for known vulnerabilities: none that reaches it.
- The source, the image and the Agent's packages are published on GitHub from this release on, each release as one commit.
- A faster and more reliable CI, and fixes for tests that failed now and then.


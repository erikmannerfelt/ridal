# Running a site

A **site** is one server hosting many projects from one address, with one
list of people. It is what `ridal server start` serves.

Use a site when the same group of people should be able to reach more than
one project without a separate account on each. If you only have one project
and work on your own machine, you do not need one: `ridal gui` serves a
single project with no accounts, as a site of one (its project is at
`/p/default/`). `ridal server start` refuses a bare project rather than
guessing which you meant.

## Making a site

```console
$ ridal site init /srv/ridal --name "Glaciology 2026"
$ ridal site account add jane --server-admin --path /srv/ridal
$ ridal site project add dronbreen --name "Drønbreen 2025" --path /srv/ridal
$ ridal server start /srv/ridal
```

`site init` writes the marker and an empty `projects/` directory. The first
account must be a server administrator, since there is nobody yet who could
approve it in the browser; `site account add` prints a one-time invite link.
`site project add` creates an
empty project directory, and you can copy an existing project into
`projects/<key>/` instead if you already have one.

`ridal server start` takes the **site** directory, not a project. Its
[server options](server) are on the next page.

## What is where

```text
/srv/ridal/
  ridal-site.toml      the site: its name and which projects are archived
  accounts.json        everyone who can sign in (readable by its owner only)
  session.key          signs login cookies (readable by its owner only)
  tokens.json          API tokens, as hashes (readable by its owner only)
  audit.jsonl          who changed accounts, memberships and projects
  preferences/
    <name>.json        one person's site-wide settings, such as the theme
  projects/
    dronbreen/         an ordinary project directory
    share-anna/
```

The site owns **identity**: accounts, API tokens, the session key and the
site ledger. Each project owns its **data** and its own memberships, exactly
as it would standing alone. A project directory never contains a password,
so it stays portable: copy it to another site, or open it with `ridal gui`,
which ignores its memberships and leaves them as they are.

## The browser

The **landing page** (`/`) lists the projects you are a member of; a server
administrator sees every project. A public project is **unlisted**: anyone
with its link can open it, but it is never shown to someone who is not a
member. Each row says how many radargrams and members the project has and
what you are in it. A server administrator also gets an **Edit** menu on each
row, to rename, archive or delete the project, and **New project** above the
list.

**Site settings** (`/settings`) holds what belongs to you and, for a server
administrator, to the site:

- **My settings**: your theme, the same on every project.
- **API tokens**: the tokens your scripts sign in with (see
  {doc}`accounts`).
- **Accounts** (server administrators): everyone who can sign in and the
  projects they belong to. Add someone with a one-time link, to a project
  with a role if you like, or several people at once; reset a password; make
  someone a server administrator; or remove an account. Changes apply at
  once.
- **Everyone's tokens** (server administrators): every API token on the
  site, to look over or revoke.
- **Server** (server administrators): what the server is doing now, and the
  processing queue.
- **History** (server administrators): the site ledger, see below.

On site pages, the **Site** menu has **Projects** and **Site settings**. On a
project's pages, the **Project** menu has **Radargram catalog**, **Layers**,
**Processing** and **Project settings**, then **All projects**, which leaves
the project for the site's list of projects, and **Site settings** when you
are signed in. The Ridal logo always opens the project you are in. Your name
is at the right, with **Sign out** under it.

## Who may do what

Two separate things decide what someone can do:

- A **server administrator** flag on the account. A server administrator
  creates projects and accounts, and acts as an administrator in every
  project. Granting it is a deliberate step: the account must already have a
  password, and the change is confirmed in the browser.
- A **project role** — `viewer`, `picker`, `operator` or `admin` — and a
  **download scope**, held per project; see {doc}`accounts`.

A project administrator (a member with the `admin` role) manages their own
project's people, and can create an account for it — but only that one
membership. Making someone a server administrator, removing their account,
or resetting a password stays with a server administrator on site settings.

## History

Every change to accounts, memberships and projects is appended to
`audit.jsonl` at the site root, one line per change, with who did it and
when. Once the file reaches 2 MiB it is renamed to `audit.1.jsonl`, replacing
the one before, so the history kept is bounded. Server
administrators can read the whole log under **History** on site settings;
project administrators see their own project's slice under **History** on
the project's settings page.

It is a record to work out what happened, **not a security control**: anyone
who can edit the site directory can edit the file, and Ridal has no
tamper-evidence to offer. The same is true of a project's `audit.jsonl`,
which records changes to its radargrams.

## Archiving and deleting

Archiving a project from its row's **Edit** menu makes it read-only
everywhere, its members and access policy included, while keeping its data
and its memberships. Only an archived project can be deleted, which removes
the whole project directory for good; unarchive it instead if there is any
doubt.

## Publishing a finished site

`ridal server start --read-only` makes everyone a `viewer`, whatever their
account says, and accepts no changes at all. A read-only site needs no
accounts, which makes it a simple way to publish finished projects. Its
landing lists nothing, so share each project's link. It still
belongs behind HTTPS; see {doc}`reverse-proxy`.

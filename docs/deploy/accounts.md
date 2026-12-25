# Accounts and permissions

There are two separate ideas, and keeping them apart makes everything else
simpler:

- A **site account** is a person: a name and a password, at the site root.
- A **membership** is that person's role in one project. A project holds
  members; it never holds a password, so it stays portable.

Until a site has accounts, everyone who opens it is the same anonymous
reader. `ridal gui` has no accounts at all: whoever is at the machine is an
implicit `default` user who can pick, curate radargrams and change the
project's settings, and any memberships the project carries from a site are
ignored. That is exactly right on your own computer. As soon as other
people can reach the server, make a [site](sites) and give it accounts.

:::{important}
Accounts use passwords, and passwords must only travel over HTTPS. Read
{doc}`reverse-proxy` before anyone signs in over a network.
:::

## The first administrator

The first account has to be made on the machine that holds the site, since
there is nobody yet who could approve it in the browser:

```console
$ ridal site account add jane --server-admin --path /srv/ridal
```

This prints a one-time invite link, as a path like `/invite/…`. Put the
address people use to reach the server in front of it, and send it to Jane
the way you would send a password. She opens it, chooses her own password,
and is signed in. The link works once and expires after 7 days.

From then on, the site has a **server administrator**, who creates projects
and accounts and acts as an administrator in every project. New accounts are
made in the browser at **Settings → Accounts**; see below.

## Server administrators

The server-administrator flag on an account is not a project role. A server
administrator creates projects and accounts, renames, archives and deletes
projects, and has every project's `admin` rights without needing a
membership. Under **Settings → Server** they also see what the server is
doing and its processing queue, and can cancel anyone's processing job; see
{doc}`server`.

Granting it is deliberately deliberate. The account must already have set a
password — never an invite, whose link would otherwise hand the whole site
to whoever used it — and the change is confirmed in the browser. The last
server administrator cannot be demoted or removed, or nobody could manage
the site.

## Project roles

Each membership has one role, and each role can do everything the roles
above it can:

| Role | Can |
|---|---|
| `viewer` | Browse the catalog, open radargrams, set their own display preferences, and keep render profiles of their own. |
| `picker` | Pick and save their own interpretations, make private derived items, and save interpolated maps. |
| `operator` | Upload, replace, copy and remove radargrams, give a radargram a new id when every pick on it is their own, correct their metadata, define layers, project-wide derived items and the project's render profiles, change the project's settings, add outlines, list and delete everyone's saved maps, and see in the pick manager how much everyone has picked. |
| `admin` | Manage this project's members and access settings, release derived results and share maps computed from everyone's picks, set the project's size limit, archive someone's picks, restore archived picks, move everyone's picks to a new radargram id, and permanently delete archived picks. |

Nobody can change someone else's picks, not even an administrator. An
interpretation belongs to the person who drew it. What an administrator can
do instead is *archive* it: the picks are no longer shown, counted or
exported, and are kept, still attributed, until an administrator purges
them. Purging is the only way picks are destroyed. Moving picks to a new
radargram id copies them as they are, changing only which radargram they
name, and never onto picks their owner already has there.

What the pick manager shows an operator is counts and coverage, never the
picks themselves: opening or downloading someone else's picks still needs the
`picks` download scope.

### Notes

Notes and tasks on radargrams, groups and the project are for the people
who prepare the data, not for the people picking it: someone who reads what
others think of a radargram no longer picks it independently. So by
default only operators and administrators read them. Under
**Settings → Access**, **Notes: Read by** can open them to pickers, or
to viewers as well.

| Who | Can |
|---|---|
| Reads notes, and is a `picker` or above | Post notes, tasks and replies; edit their own; delete and convert their own between note and task. |
| Reads notes, and is a `viewer` | Read only. |
| Does not read notes, and is a `picker` or `operator` | Post *blind*: a note or task on a radargram that the people who read notes see. Afterwards they see their own posts and whether each was resolved, but not the replies, so the others can discuss it before answering. |
| `operator` | Resolve anyone's task, and reopen it. The author of a task may reopen it too. |
| `admin` | Delete or convert anyone's entry, and restore the notes of a removed radargram once it is added again. Nobody edits someone else's words. |

Resolving, reopening and converting are written into the thread, with who
did it and when, and so is each new revision of a radargram, so a note
written before a reprocessing reads as one. A deleted entry leaves a line saying who deleted it, so the
replies quoting it still make sense. Notes need an account: someone who is not
signed in never sees them, even in a project anyone can read.

## Downloads

Separately from their role, each membership has a **download scope**, which
says what that person may take away from the project. Each scope includes
the ones before it:

| Scope | Can download |
|---|---|
| `none` | Nothing. |
| `results` | Derived results, such as a consensus layer, but nobody's individual picks. |
| `picks` | Picks, as the stored files: their own, and other people's. |
| `derived` | Also level 2 points and rendered radargram images. |
| `all` | Also the radargram files themselves, their tracks, the raw data they are made from, and the project's DEMs. The default. |

`results` comes before `picks` on purpose. A consensus over many people's
picks reveals less than any one person's picks, so "the results, but not the
individual interpretations" is a setting worth having.

### A person's own picks

To download their own picks as a file, a person needs the `picks` scope. To
download them as level 2 points, they need `derived`.

:::{note}
Even with `none`, a person can read their own picks through the
{doc}`HTTP API <../reference/http-api>`: the whole interpretation, as JSON.
This is how the viewer draws them, so it cannot be switched off without
breaking the viewer. A download scope decides what is offered as a file, not
whether someone can get at their own work.
:::

:::{warning}
A download scope controls downloading, not seeing. Anyone who can open a
radargram is already looking at its image and its track, and someone
determined could save those piece by piece. Use download scopes to keep bulk
downloads deliberate, and to say what the project expects of people. If
someone should not have the data at all, do not make them a member.
:::

## People who are not signed in

Under a project's **Settings → Access**, **People who are not signed in** has
two project-wide settings:

**Require a login**
: Off by default, so anyone can read the catalog and only signed-in people can
  change anything. When it is on, anyone who is not signed in sees nothing but
  the sign-in page.

**May download**
: What someone who is not signed in may download while reading is public. The
  default is `all`.

## Managing accounts

A server administrator does this under **Settings → Accounts**. Creating an
account can name a project and role, so it arrives already belonging
somewhere; the invite link that follows is shown only once. Changes to the
server-administrator flag take effect on that person's next request, even if
they are already signed in.

To reset a password, issue a new invite link for that account. The old
password keeps working until the new link is used, so a lost email never
locks anyone out.

Removing an account keeps that person's interpretations, still under their
name, since picks are part of the results rather than of the account. Their
memberships are removed from every project, and so are their preferences and
personal render profiles, so an account created later under the same name
starts with none of them.

A project administrator cannot create an account under a name that any
project on the site still has a membership for, since whoever holds that
name would inherit the membership. A server administrator can, which is how
the members of a project copied into the site are reconnected.

The same can be done from the command line on the server:

| Task | Command |
|---|---|
| Add someone | `ridal site account add jane --path /srv/ridal` |
| List accounts | `ridal site account list /srv/ridal` |
| Grant or revoke server administration | `ridal site account set jane --server-admin` / `--no-server-admin` |
| Issue a new invite link | `ridal site account reset jane --path /srv/ridal` |
| Remove an account | `ridal site account remove jane --path /srv/ridal` |
| Add a class | `ridal site account add-bulk --count 20 --project dronbreen --path /srv/ridal` |

## Managing a project's members

Under a project's **Settings → Members**, an administrator of that project
changes each member's role and download scope, which apply as soon as they
are made. **Make an invite link** creates a brand-new account and a link that
grants only this project, with the role and download scope chosen here. **Add
an existing account** gives someone who is on the site already a place in this
project.

A project administrator can do this without being a server administrator,
and can remove a membership — but not the account itself. Deleting,
resetting and promoting accounts stays with a server administrator on site
settings.

## A class or workshop

To give a group of people accounts at once, a server administrator opens
**Settings → Accounts → Add several people**, and a project administrator
opens **Settings → Members → Add several people** (which grants only that
project). Choose how many accounts, their role and download scope, and
either a name prefix, which gives `student-01`, `student-02` and so on, or
random friendly usernames. **Make invite links** then gives every account
its own one-time link, so that each person sets their own password.

If handing out links is impractical, **Make passwords instead**
makes the passwords for you instead, after you confirm that you understand
the risk. Shared passwords are weaker than invite links, since you know them
too, so keep them to short, supervised sessions. Administrator accounts are
never made this way.

The same is available on the server's command line:

```console
$ ridal site account add-bulk --count 20 --project dronbreen --role picker --path /srv/ridal
```

prints one invite link per account. `--random-names` draws from the friendly
names instead of `--prefix`, and `--passwords --i-know-what-i-am-doing`
generates passwords, which are written to a file (`--out`, by default
`passwords.txt`) rather than to the terminal. Hand them out and delete it.
Without `--project` the accounts belong to no project yet.

A batch never takes a name that an account already has, nor one that any
project still lists as a member, so a new account cannot inherit someone
else's place in a project.

## Sessions and passwords

A sign-in lasts 14 days. Passwords are stored only as Argon2id hashes, and
invite links only as hashes, in the site's `accounts.json`, which is readable
by its owner only. A project's `ridal_data/users.json` holds only memberships
and the access policy — no passwords. Deleting the site's `session.key`
signs everyone out.

After a failed sign-in, the next attempt at the same name must wait: one
second after the first failure, doubling with each one after that, up to
five minutes. Until then, Ridal answers `429` with the code
`too_many_attempts` and a `Retry-After` header, without checking the
password. A successful sign-in clears the wait, and a name without an
account is treated the same way, so the answer does not reveal which names
exist. Nobody is ever locked out: the account's owner can always sign in
once the wait is over. Limiting attempts from one address across many names
is the reverse proxy's job; see {ref}`login-rate-limits`.

(api-tokens)=
## API tokens

A script authenticates with an **API token** instead of a password. A token
belongs to an account and lists the projects it may act in, each with a
**ceiling**: a role and a download scope. In each of those projects the token
has the lower of its ceiling and the account's own membership, so a viewer
token for one project and an operator token for another are one token, and
an operator never needs an administrator's token for operator work. A token
never has more than its account has *now*: demoting the account, or removing
it from a project, applies to the token on its next request.

A token cannot:

- reach a project it is not granted;
- manage accounts, memberships or the site's settings;
- create or revoke tokens, including itself;
- act as a server administrator, even when its account is one. A server
  administrator's token is an administrator only in the projects it is
  granted.

A token that is wrong, revoked or expired is refused outright rather than
treated as someone who is not signed in. Like a password, a token is refused
by a server reachable over the network without HTTPS
(see {doc}`reverse-proxy`).

Make one under **API tokens** on the **Site settings** page
(each project's settings page links to it), which lists your tokens and
revokes them too. Each grant picks one of your
projects, and its role and download scope start at your membership's and can
only go down from there. A server administrator also finds every account's
tokens there, under **Everyone's tokens**, and can revoke any of them.

On the server, the command line does the same for any account:

```bash
ridal site token add anna --name laptop --grant dronbreen:operator --grant austfonna:viewer:results
ridal site token list
ridal site token revoke 3f9a2c1d0b8e7a65
```

`--grant` takes `PROJECT:ROLE` or `PROJECT:ROLE:DOWNLOAD`; without a
download scope, the membership's applies. A grant above the account's
membership is refused. A token lasts 90 days unless `--expires` says
otherwise (`30d`, `12w`, `2y` or `never`). It is shown once, by the page or
the command that made it, and stored only as a hash, in the site's
`tokens.json`. Send it as `Authorization: Bearer <token>`. Removing an account
removes its tokens, and deleting a project removes it from every token.
Creating and revoking a token are recorded in the site history.

## Publishing a finished site

`ridal server start --read-only` makes everyone a `viewer`, whatever their
account says, and accepts no changes at all, including to accounts,
memberships and projects. A read-only site needs no accounts, so it is a
simple way to publish finished projects: the landing lists nothing, so share
each project's link. It still belongs behind HTTPS.

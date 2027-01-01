# tend

Have intention, pay attention. tend links the personal TUIs (forgelink, arrtui, ledgerline, unlisted, and whatever comes next) through Taskwarrior. Things to watch, hear and read are lists that become tasks. Some tasks run a preparation action tied to their type when they do, and server timers add a task for each run, so every piece of automation shows up in forgelink as a task with a result.

The workspace has three crates:

- `crates/tend`: the shared library. UDA names, the registry format, the action protocol, and media fields and progress parsing. Every app that joins depends on it.
- `crates/dispatch` (binary `tend`): the dispatcher service, `tend schedule` for timers, and the built-in paper and book actions.
- `crates/capture` (binary `jot`): an offline inbox and lists for the phone, holding its own taskchampion replica.

## How a task moves

A task's `tend_stage` says where it is in its life:

```
inbox   jotted (on the phone, or with w in forgelink), not looked at yet
list    triaged into a type with m: "a film I want to watch some day"; looked up
task    promoted with +: in progress, and the dispatcher acts on it
paused  started and set aside (z): off the plan, its open chunks held back with it
logged  watched or read ad hoc (J in forgelink), never listed: only looked up
```

Triage gives the item a type and moves it to `life.<area>.<slug>` (the type's area), so it lands in forgelink's life areas like any other task. The dispatcher runs the type's `lookup` on a list item, so its year, pages, runtime and the rest are there before it's begun, and nothing is requested or downloaded. Promoting a list item, or a timer's task coming due, is what makes the dispatcher run the type's action. The result goes back onto the task:

```
tend_state   running, requested, wanted, grabbed, ready, done, failed
tend_status  one line from the action ("Radarr: added", "in Jellyfin", "exited 3: oops")
tend_ref     the app's own id (radarr:42)
tend_file    a file the action produced (the paper's PDF)
tend_trace   the trace ID the run logged under, in every app it touched
tend_acted   when the action first ran
```

How an entry moves between those stages is `tend::lifecycle`, which forgelink and jot both follow:

```
promote (+)     list or logged → task. The state and status are cleared while tend_acted is
                empty (the state is the lookup's), so the action runs once; after that,
                promoting again keeps the action's state.
pause (z)       task → paused, the entry's and its open chunks' scheduled cleared, the chunks
                at tend_stage:paused. Resume (z or +) → task, the chunks back on the plan from
                today, in span order on their weekdays, each session on its next weekday.
unmark (-)      task → list when nothing was logged on it (its unstarted chunks deleted),
                else → paused. tend_acted is set when it has a state.
finish (d)      done, with feelings and a note. Short of a known end (p. 143 of 428) it's
                dropped instead: tend_outcome:dropped. Either can be flipped when finishing.
again (+)       on a finished or dropped entry: a new entry at task, with the work's fields
                but not the progress or feelings, and tend_previous naming the old one,
                which stays finished.
```

Logging progress on a listed entry promotes it, and on a paused one resumes it.

Actions also store what they found about the thing, in shared UDAs every app can read offline (`uda::MEDIA`): `author`, `pages_total`, `released` (the year), `runtime` (minutes; per episode for a series), `director`, `genres`, `overview`, `episodes_total`, `artist`, `tracks`, `venue` and `doi`. The year is `released` rather than `year` because Taskwarrior reads `year:1995` as description text, not an attribute, so `task modify` would rename the task. `page` and `episode` hold how far you've got, and `feelings` (comma-separated) what you logged on finishing it. `words_total` is the words in the whole text, counted from a paper's PDF (or set by hand on a book), for reading time. A chunk of an entry (`pp. 101–200`) carries the span it covers in `tend_from` and `tend_to`. An open session (`Read Dune`) has no span until it's finished: `tend_days` holds the weekdays it rolls on (`sat,sun`, or `daily`), and `tend_minutes` the time it took, when given.

A `list` or `logged` entry is never acted on, so nothing is requested or downloaded for it. The dispatcher runs the type's `lookup` once instead, when it has one, and writes its fields and state like an action's, finished entries included (a film logged ad hoc is completed as it's logged). A lookup is never followed, and its `done` doesn't complete the entry. A `paused` entry is never acted on, but an action still in progress (a download) keeps being followed.

`ready`, `done` and `failed` are terminal. Any other state is followed: the type's `follow` command runs every `follow_every` until it reaches one. `done` also completes the task. `ready` leaves it open, because the preparation is finished and the watching, listening or reading is yours. `!` in forgelink clears the state, so the next sweep runs it again.

## Registry

`~/.config/tend/registry.toml` (or `$TEND_REGISTRY`) lists every app and the task types it owns. On the personal hosts it's generated from `~/.config/nixos/modules/tend/registry.nix`, and the build fails if it doesn't parse. `tend registry` prints what it declares.

```toml
[apps.arrtui]
description = "nixflix"
host = "htpc"                 # where it runs; forgelink launches over ssh -t from anywhere else
launch = ["arrtui"]           # empty for headless apps
units = ["radarr.service"]    # system or user units the Directory shows
repo = "github.com/KaheroH/arrtui"

[types.film]
app = "arrtui"
area = "watching"             # list items live in life.watching.<slug>
on = "promote"                # promote (default), schedule (timers), or none
action = ["arrtui", "act", "request", "film"]
follow = ["arrtui", "act", "status", "film"]
follow_every = "15m"
lookup = ["arrtui", "act", "lookup", "film"]   # fields only, for entries logged ad hoc
protocol = "json"             # json (default) or exit
timeout = "2m"                # default 10m
# timer = "…"                 # for on = "schedule": the timer that adds the tasks
# split = "pages"             # pages, episodes, time or listen: what forgelink's b splits what's left by

[types."unlisted.attention"]
app = "unlisted"
on = "none"                   # only names tasks an app raises for you
```

### Local list types

List types made in forgelink's list form (`y`, then "new list type…") go in `types.toml` beside the registry (or `$TEND_TYPES`). They only list: each joins as `on = "none"` under the `tend` app, with no commands, and a name the registry already has is refused rather than overridden.

```toml
[types.boardgame]
description = "a board game to play"
area = "playing"
split = "time"
```

forgelink rewrites the file whole, through a symlink to its target, and refuses a target in the Nix store. On the personal hosts `~/.config/tend/types.toml` links to `modules/tend/types.toml` in the NixOS config, so a new type works at once and git carries it to the other hosts.

## Actions

An action is any command. It gets the task as Taskwarrior JSON on stdin, with `TEND_TRACE_ID` and `TEND_TYPE` in its environment, and prints one outcome as its last line of stdout:

```json
{"state": "requested", "summary": "Radarr: added", "fields": {"tend_ref": "radarr:42"},
 "followups": [{"key": "x:1", "description": "Check something by hand", "type": "x.attention",
                "project": "life.actions.x", "annotation": "…", "due": "2027-01-01T00:00:00Z"}],
 "settles": ["x.attention"]}
```

Only `state` is required. `fields` sets UDAs on the task, and a field this replica doesn't know is skipped with a warning (Taskwarrior would otherwise read `name:value` as description text). `followups` are tasks the app needs you to do: they're added once per `key` while one is pending. `settles` names types whose pending follow-ups the run no longer reports, and completes them, so a fixed problem drops off the list by itself.

With `protocol = "exit"` a command that predates tend still works: exit 0 is `done` with the last stdout line as the summary, and anything else is `failed` with the last stderr line.

## Timers

A timer doesn't run the job. Its service runs `tend schedule <type>`, which adds a task scheduled for now under `life.actions.<app>`, and the dispatcher runs it. So every run is on forgelink's plan with its result, a failed run stays visible until it's retried, and a run moved to another day happens then. If a run of that type is already waiting, `tend schedule` adds nothing.

## Dispatcher

`tend dispatch` watches the Taskwarrior database and sweeps when it changes (and every 30 s, for scheduled times passing). It runs up to `max_runs` actions at once and kills any that pass their timeout. After writing results it runs `task sync`, when this replica has a sync server, so the other replicas see them on their next sync.

```
tend dispatch [--once] [--flow]   --once sweeps, waits for those runs and exits;
                                  --flow shows the data-flow view
tend schedule <type> [--at WHEN]  WHEN in Taskwarrior syntax, default now
tend registry
tend act paper|book|audiobook|game
                                  the built-in actions
tend act game lookup              a game's details only, for ad hoc logging
```

Settings are in `~/.config/tend/config.toml` (or `$TEND_CONFIG`), every key optional:

```toml
max_runs = 4
sync = "auto"                      # auto (if this replica syncs), on, off
papers_dir = "/data/media/papers"
# unpaywall_email = "…"            # Unpaywall requires one; unset skips it
# igdb_file = "/run/secrets/tend_igdb"   # {"client_id", "client_secret"} of a Twitch app; unset or missing skips IGDB
# audible_region = "us"                  # the Audible store tend act audiobook asks Audnexus about
```

## Built-in actions

`tend act paper` takes an arXiv ID, a DOI or a title from the description. It reads the metadata from arXiv or Crossref, renames the task to the paper's title, sets `author`, `released`, `venue`, `doi` and `pages_total` (from Crossref's page range, or by counting the downloaded PDF's pages), and `words_total` (the words in the downloaded PDF's text, references included; a scan with no text leaves it unset), and saves an open-access PDF to `papers_dir` when one exists: arXiv's own, Unpaywall's best open-access copy when an email is set, then Crossref's PDF links (often paywalled, so they're tried last). No contact details are sent unless that email is set.

`tend act book` looks the title up on Open Library (`Dune by Frank Herbert` narrows it to an author) and sets `author`, `pages_total` and `released`. It doesn't download anything. Readarr, the book counterpart of Radarr, is retired upstream (https://wiki.servarr.com/readarr), so books get metadata only.

`tend act game` looks the title up on Wikidata (video games only, `Hades (2020)` narrows it to a year) and sets `released`, `developer`, `genres` and `platforms`. The release year is the preferred-rank date, else the earliest that isn't early access. With `igdb_file` set it also asks IGDB, which adds `overview` and `length` (its normal time to beat, in minutes) and fills anything Wikidata lacked. Then it checks the local libraries: Steam's `appmanifest_*.acf` files in every library folder, and Heroic's Epic, GOG and Amazon caches under `~/.config/heroic/store_cache`. Installed is `ready`, and owned-but-not-installed or not owned is `wanted`, with the store and ID in `tend_ref`. It never buys, downloads or installs anything. The summary says when a source was skipped or failed, and why. `tend act game lookup` returns only the details.

`tend act audiobook` asks Audnexus (https://api.audnex.us, a public mirror of Audible's catalogue) for the book by its ASIN, and sets `author`, `narrator`, `length` (the running time, in minutes), `released`, `genres` and `overview`, with `audible:<ASIN>` in `tend_ref`. Audnexus has no title search, so the ASIN comes from the entry's `asin` field, or else from its title: a bare ASIN (`B08G9PRS1K`), an Audible URL, or one beside the title. One taken from the title also renames the entry to Audible's title and moves the ASIN to `asin`. Nothing is downloaded. `audible_region` picks the store, since ASINs and running times differ between them.

An audiobook's progress is its position (`split = "listen"`): a session gives where you stopped as a time (`5h10m`, `5:10` or `5:10:42`, with the time it took after it if you like), kept in `played` in minutes, and it ends at its `length`, as a book ends at its last page.

Progress on a game is time (`split = "time"`): forgelink logs each session as a duration and a note (`1h30m Beat the second boss`) and adds it to `played`, in minutes.

## jot

`jot` is the inbox on the phone. It runs in Termux and needs no physical keyboard: everything is a tap (Termux sends touches as mouse events), and text comes from the on-screen keyboard. Notes go into the phone's own taskchampion replica as `tend_stage:inbox` tasks, so it works offline. It syncs with htpc's server at start, two seconds after each change, every five minutes while open, and on Sync. forgelink's Inbox shows the notes after htpc's next sync.

Lists shows what forgelink's Lists pane does: every entry by type, in progress (`▸`, with the action's state), in progress with nothing logged yet (`▹`), paused (`‖`), then listed (`○`). Show done adds finished (`✓`) and dropped (`✗`) ones. Each row has its short progress (`p. 143/428`, `1995 · 170 min`, `5h/~20h`). A tap opens an entry: its type, area and phase, every field it has set, its open chunks and sessions, its overview and its notes. Tap the lower half to page down, the upper half to page up. The buttons are the ones its phase allows:

```
Log      where you stopped (`230`, `230 45m`; for an audiobook `5h10m`; for a game `1h30m Beat the second boss`),
         with `@ yesterday` (or a weekday, `dec 20`, `2026-12-20`) after it when it wasn't today,
         then feelings, then a note: finishes the open session (and puts the next on its
         next weekday after today), else the earliest chunk, else records a finished session
         of its own; the entry's page, episode or played moves up, never down. A listed
         entry is promoted and a paused one resumed in the same commit
Finish   feelings, then a closing note: done, and its open chunks and sessions deleted.
         Drop, when it's short of its end, does the same with tend_outcome:dropped;
         As finished / As dropped flips it
Promote  list or logged → in progress, with a new tend_trace; acts on the second tap
Pause    in progress → paused, its open chunks unscheduled and held
Resume   paused → in progress, its held chunks scheduled again from today
Unmark   in progress → list, or paused once something was logged; acts on the second tap
Again    a finished or dropped entry → a new entry in progress; acts on the second tap
Retry    clears tend_state and tend_status, for the dispatcher to run it again
Edit     the title and the area's fields; an empty field is removed
```

Log new, on Lists, is forgelink's `J` on something new: tap its type, type the title with `@` and a day if it wasn't today (`Heat (1995) @ dec 20`), then for a book, series, audiobook or game where it stopped (`120 40m`, `5h10m`, `1h30m`; empty when you finished it, `20h done` for a finished game), then feelings and a note. A finished one is completed on that day. One that stopped part-way stays open in Lists, at that page, episode, position or time, with the part as a finished session. Either way it's `tend_stage:logged`, so the dispatcher only runs its type's `lookup` and never its action, and it carries forgelink's tag so forgelink's Lists and Diary read it.

The feelings offered are Cowen and Keltner's 27 categories (PNAS 2017) unless `feelings` in `jot.toml` sets others, laid out in as many columns as the screen fits.

The Flow view works by tap too: tap a node, a log line or a trace entry to select it, tap it again to open it (the node's latest warning's trace, or the line's), and tap the footer's hints to press them. Back closes a trace, then the view.

These write what forgelink's `d`, `J`, `+`, `z`, `-`, `!` and `Y` write, so the Diary, Stats and the dispatcher read them the same way after htpc syncs. The dispatcher only acts once htpc's replica has the change.

The phone has no NixOS config, so jot reads `~/.config/tend/registry.toml` and `types.toml` (or `$TEND_REGISTRY`, `$TEND_TYPES`) only if you copy them over from a personal host. Without them, an entry's area comes from its project (`life.<area>.…`) and its unit from the area: pages for reading, time for playing, episodes for watching when it has `episodes_total`. Lists then says so on its first line, and Promote can't say whether the type's action runs.

With a keyboard, n/e (or the arrows) move, i or Enter opens, h or Esc goes back, Space ticks a feeling, Tab flips finished and dropped, v toggles done in Lists, and Ctrl-l switches between Inbox and Lists. On an entry, forgelink's keys press the buttons: l Log, d Finish or Drop, + Promote or Again, z Pause or Resume, - Unmark, ! Retry, Y Edit.

Build it in Termux:

```
pkg install rust
cargo install --git https://github.com/KaheroH/tend tend-capture
```

Then `~/.config/tend/jot.toml`:

```toml
server_url = "http://<sync-host>:10222"          # the taskchampion-sync-server
client_id = "…"                                  # the same client ID as the other replicas
encryption_secret_file = "~/.config/tend/jot-secret"
# data_dir = "~/.local/share/jot"
# feelings = ["awe", "nostalgia"]               # offered on finishing; default Cowen and Keltner's 27
```

The secret file holds the Taskwarrior sync encryption secret (from `secrets/taskwarrior.json` in the NixOS config). Make it mode 600. Until the config exists, changes stay on the phone and the status line says what's missing.

## Logs

Every binary logs JSON lines to `~/.local/state/tend/logs/` (`tend-dispatch`, `tend-act`, `tend-cli` for `schedule` and `registry`, and `jot`), filtered by `TEND_LOG` (`JOT_LOG` for jot), default `info,tend=debug`. A run's trace ID comes from the promote that started it (forgelink writes it as `tend_trace`) and is passed to the action as `TEND_TRACE_ID`, so one grep for it finds the key press, the dispatcher's decision and the app's own log lines.

## Joining an app

An app joins by adding itself and its types to the registry and, where it has a job to do, accepting the task JSON on stdin and printing an outcome. Rust apps can use the `tend` crate for both (`tend::protocol::read_task`, `tend::Outcome`, `emit`). arrtui (`arrtui act`), unlisted (`scan --outcome`, `mail --outcome`) and ledgerline (`sync --outcome`) are the worked examples.

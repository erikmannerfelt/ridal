# The browser GUI

Ridal has a web interface for looking at processed radargrams, for picking
reflectors in them and, on a server, for processing and managing them. The
interface is the same whether it runs on your own computer with `ridal gui`
or for a team with `ridal server` (see {doc}`../deploy/index`).

## Starting it

```bash
ridal gui path/to/project
```

`ridal gui` serves one directory (or one `.nc` file) on your own computer
only, prints the address to open, and stops when you press Ctrl+C. Without a
path, it serves the project it finds by searching upward from the current
directory, or the current directory itself if there is none.

Every processed Ridal `.nc` file below the directory is found and listed.
Picks need somewhere to be saved, which is a **project** made with
`ridal project init` (see {doc}`../getting-started/quickstart`), so without
one, radargrams can be looked at but not picked.

Radargrams are rendered by the server in tiles, and only the parts that are
being looked at, so a radargram that is larger than what the browser could
hold is no problem. Files processed by a Ridal old enough to predate
radargram ids are listed as needing reprocessing.

The bar at the top of every page says where you are and has the menus:
**Project** leads to the pages described below, and **Help** to this
documentation.

Anyone at your computer can use `ridal gui` without signing in, so it takes
care that other web pages cannot. It answers only to the addresses
`localhost`, `127.0.0.1` and `[::1]`, and refuses changes that a browser says
were sent by another website. Scripts, `curl` and the Python client are not
affected. To drive the API from a web page of your own on another address,
start it with `--allow-cross-site-requests`, which turns both checks off.

## The catalog

The first page lists every radargram in its **group**, which is the survey,
campaign or site given with `--group-name` when it was processed (or later
in the GUI), beside a map of where they were recorded. The name or the picture
opens a radargram in the viewer. A click on the rest of its row marks its track
on the map and shows its id, size, track length, file and processing date, and
how much of it has been picked.

- **Find a radargram** lists what matches a name, an id, a group or a file, and
  **Show only** what has no picks, has open tasks, is out of date with its
  processing profile or is unlisted.
- **Groups**, on the left, takes you to a group, both in the list and on the
  map. The box beside its name decides whether its tracks are on the map, and
  the arrow at its heading folds its radargrams away. Both are for this page
  only: how it opens is set under **Opening the catalog** in your settings,
  with a default for the project in its settings. The tracks and overviews of
  what is not shown are not loaded, so hiding them makes a large catalog
  quicker to open on a slow connection.
- **Display** has two views: a **List**, and **Strips**, where every overview is
  as long as its line. The view and the size are remembered by your browser.
  The **overview profile** decides how the overviews are drawn and the
  **viewer profile** what a radargram is opened with (see {doc}`rendering`);
  **Save the profiles as my defaults** keeps your choice of them.
- **Download** on a group, or in the menu bar for the whole catalog, gives the
  picked and derived layer points of every radargram in it as one file, and
  their tracks as GeoJSON.
- **Edit → Edit properties** gives a radargram a name and a group of the
  project's own without changing its file, so that reprocessing does not lose
  them. The same dialog marks a radargram as **Unlisted**, which leaves it
  out of listings and merged downloads (although it can still be opened by
  anyone who knows its address), and sets its horizontal scale and the
  bounds of its topographic correction. **Rename…** at a group renames it.
- **Edit → Change id…** gives a radargram a new id. An id cannot be
  changed in place, because picks and revisions are keyed by it, so the
  radargram is copied under the new id with its settings, raw data and
  processing profile, everyone's saved picks are moved onto the copy, and
  the old radargram is removed, which archives anything left behind.
  Unsaved picks are not moved: the dialog says who has saved picks on the
  radargram or opened it in the last day, and asks you to retype its id
  when anyone else has. Someone who saves on the old id afterwards is told
  the new one. Moving other people's picks needs the `admin` role, and
  links, downloads and scripts that use the old id keep it.
- **Add data**, for an `operator`, uploads a processed radargram, makes a new
  one from raw data, or adds the raw data of a whole survey at once (see
  [below](#adding-raw-data-in-bulk)).

A file over 64 MiB, such as a large radargram or DEM, is uploaded in chunks.
A chunk that fails is sent again from where the server got to, so a dropped
connection costs seconds rather than the whole upload. If the upload stops
anyway, or the page is closed or reloaded, choosing the same file again goes
on from where it stopped, for up to a day.

## The viewer

The viewer shows one radargram. Left of it are the **Layers** drawn over it,
its **Display** settings, and the other radargrams of its group, each a click
away. Right of it are the map, the **Notes** and the **Metadata**. The two
buttons at the end of the toolbar close and open the sides, and the edge of
the right one can be dragged. On a phone these are tabs under the radargram.

Scrolling or pinching zooms, and dragging pans. **Whole line** shows all of the
radargram at once, and **View → Full depth** its full height where you are.
**Full screen**, or the **F** key, gives the radargram the whole screen, with
only the tools and the line at the bottom; **F** or Escape goes back. A
browser that does not let a page fill the screen shows it over the whole page
instead.

The line at the bottom reports what is under the cursor: the trace number,
the distance along the profile, the two-way travel time, the depth, the
elevation of that point (i.e. the surface elevation of the trace minus the
depth), and the sample number. The values of listed derived attributes are
added to the same line.

**Display** only changes how the radargram is drawn:

Viewer profile
: The render profile the radargram is drawn with (see {doc}`rendering`),
  listed as built-in, the project's and your own. **Edit profile…** opens the
  profile editor (see
  [tuning a profile in the viewer](rendering.md#tuning-a-profile-in-the-viewer)).

Width
: Stretches or squeezes the radargram horizontally, from 0.25× to 8×.

Contrast, Brightness
: Adjust the image on screen only, while downloads use the render profile as
  it is.

Smooth when zoomed in
: Blends between samples when zoomed in past one screen pixel per sample.
  When it is off, each sample is drawn as a block, which shows whether an
  edge in the image comes from the data or from the drawing.

Show the radargram
: Unticked, only the picks and derived layers are drawn, which helps to see
  a pick in a colour close to the reflector it follows. It is ticked again
  whenever the page loads.

**Save as my defaults** opens every radargram with this profile and width from
then on, unless a radargram has a width of its own.

**Topography**, in the toolbar, draws each trace at its elevation, so that the
surface follows the terrain (see {doc}`coordinates`). **View → Recentre on the
data** fits the view to the traces on screen again if a pan has drifted into
the empty space above or below.

**Metadata** has the file's attributes, the processing steps and their log
(see {doc}`processing`). **Layers** turns each layer on and off, as well as
other contributors' picks (see {doc}`interpretation`).

### The map

The map follows the cursor, with a marker showing where on the ground the
trace under the cursor was recorded. It shows the radargram's track and the
other radargrams of its group, on satellite imagery or on a project's own
basemaps, together with any overlays the project defines (see
{doc}`../reference/project-files`).

### The trace view

**Trace** shows one trace beside the radargram, drawn as a wiggle at the same
height. Clicking the radargram chooses the trace, and **+** and **−** change
how wide the wiggle is drawn. The bar between them can be dragged.

### Downloads

The viewer's **Download** menu has:

- **Picked layer points** and **Derived layer points**, i.e. the layers as
  points in GeoJSON or CSV (see {doc}`interpretation`);
- **Raw picks (gprinterp)**, which are your picks as stored;
- **Track (GeoJSON)**, which holds the positions of the traces;
- **Rendered image**, which is the whole radargram as PNG or JPEG in the
  current render profile;
- **Figure…**, an annotated figure (see [Figures](#figures));
- **Radargram (NetCDF)**, which is the processed file itself.
- **Raw data (zip)**, the files it was processed from, as they were uploaded,
  when the project has them. A radargram merged from several recordings has
  one numbered folder per recording, in the order they were merged.

What each account may download is decided by its download scope (see
{doc}`../deploy/accounts`).

### The Radargram menu

**Edit properties…** is the same dialog as in the catalog. For an `operator`,
**Replace with a new version…** uploads a reprocessed file for the
radargram, and **Process…** processes it again from its raw data (see
{doc}`processing`). Picks follow to the new version in both cases. **Previous
in the group** and **Next in the group** go to the radargrams beside this one
in the catalog.

### Notes

**Notes**, at the right, has what the team has said about the
radargram, as one feed in the order it happened: notes, tasks such as "this
needs more gain", and each new revision of the radargram. **Post** adds a
note and **Create task** a task that someone can resolve with its tick,
which turns grey; pressing it again reopens the task. **Reply** quotes the
entry you answer above what you write, as a chat app does, and clicking a
quote goes to the original; the cross beside the quote while you write
drops it. Edit, delete and making a note a task or back are under each
entry's **⋯**. Each change to a task is written into the feed, with a link
to the task. A note written before a reprocessing is marked as being about
an earlier revision. Several reprocessings in a row with nothing
said between them are shown as one line, which opens to list them.

Text is Markdown. **Ctrl+Enter** posts, and what you are writing is kept if
you leave the page. A thread is read again every 30 seconds while it is in view.
The tab says how many notes there are, with a dot for something new, and a
**New** label marks what someone else wrote since you last looked.

The pin beside **Create task** attaches a place on the radargram to what you
are writing: a **point**, a **box** you drag, or **this view**, which is what
the radargram shows now together with the render profile, horizontal scale,
topographic correction, contrast and brightness. Which picks and layers were
shown is not part of a view. The place is named under the note, and pressing
it goes there; **Back** returns to where you were, displayed as you had it. A
view that uses a render profile you do not have keeps yours, and says so. The
place can be changed or taken away when you edit the entry.

Where notes are is not drawn unless you ask, so that it does not steer
someone who has not picked yet: **Where the notes are**, under **Layers**, shows a pin for each, and is off again the next time you open the
radargram. Pressing a pin opens its note. When a radargram is reprocessed the
places move with the data, as picks do. One that falls partly outside the
new revision is cut at its edge, and one that cannot be placed there says why;
what was marked is kept, so it is back if a later revision covers it.

Who reads notes is a project setting (see {doc}`../deploy/accounts`). By
default only operators and administrators do. A picker who does not read
them sees **Flag a problem** instead: what they post is seen by the people
who read notes, and they see their own posts and whether each was resolved,
but not the replies.

In the catalog, a radargram with notes shows how many, or how many tasks are
open, with a dot for something new. Each group and the project have threads
of their own under **Notes**. A group's also has **Radargrams**, the
radargrams in it with notes, each linked to its viewer. The project's also has **Recent**, the latest
in every thread, each linked to its entry in the viewer (`#note-12` at the
end of a viewer's address opens entry 12 and shows its place), and for an administrator **Archived**, the notes of removed
radargrams, which can be restored once the radargram is back.

## Other pages

**Layers**
: The layers that picks are drawn in, exclusivity groups, derived items and
  the pick manager (see {doc}`interpretation`).

**Processing**
: Processing profiles, raw data that are not processed yet, DEMs and recent
  batches, each chosen at the left, where a profile also says how many of its
  radargrams are out of date (see {doc}`processing`). **Download** beside raw
  data that is not processed yet gives its files as a zip, and beside a DEM
  gives its file.

**Project settings**
: **My settings** are yours alone, such as the render profile and horizontal
  scale that radargrams open with. What you leave alone follows the project,
  and **Use the project's** beside a setting goes back to that. Below them
  are the project's own: its defaults, render profiles, basemaps and
  overlays, and for an `admin` its description, members, access, storage and
  history (see {doc}`../deploy/accounts`). **Find a setting** searches all of
  them. Changes are kept when you press **Save** at the bottom, which saves
  every page of the settings at once; only Members applies each change as it
  is made.

## Adding raw data in bulk

An `operator` can add the raw recordings of a whole survey at once with
**Add data → Raw data in bulk…** in the catalog (or **Add raw data in
bulk** on the Processing page). It is for many recordings; **Add data →
Radargram from raw data…** in the catalog is for one radargram, looked
at before it is added. There, a file of several lines or channels is read
as one of them: once the files are uploaded, the dialog lists what each
holds and you choose which one the radargram is made from.

Both forms take every value a sidecar can set (see
{doc}`../reference/sidecar`), such as the antenna frequency, the sampling
frequency, the date or an altitude offset (see {ref}`altitude-offset`), where
the files do not say them or say them wrongly. They are under **More
settings**, folded, except one the recordings cannot be read without: a VIRL
file, for example, records neither its antenna frequency, its sampling
frequency nor its date, and each is shown up front, with the reason, once
reading the files has asked for it. Under each, the dialog says what the
recordings' own sidecars set, which a value given here takes precedence
over, and a value that does not apply to the recordings (a date for RAMAC
files, whose positions have their own) is shown but cannot be given. In
**New radargram from raw data…**, changing any of them later is saved with
the raw data at once, and what is served then needs processing again.

1. **Drop the files**, every file of each recording (`.rad`, `.rd3` and
   `.cor` for RAMAC, for example). They are grouped into recordings by
   name and uploaded one at a time. A `<name>.coords.csv` from `ridal
   coords` (see {ref}`ridal-coords`) belongs to the recording of that name
   and is used in place of its own positions file, and a `<name>.ridal.toml`
   is that recording's sidecar (see {doc}`../reference/sidecar`). Each line
   of an IceRadar file and each channel of a GSSI file that holds several
   is a recording of its own, as in `ridal batch-process`: lines merge in
   time like files, and the channels of a file are never merged with each
   other. `{line}` and `{channel}` in the id pattern say which is which.
   A SkyHub `-position.csv` belongs to its `-gpr.sgy`, the `.txt` of a
   SkyHub recording cut into parts belongs to every part, and SkyHub's
   `-system.log` files are left out.
2. **Check the radargrams.** Recordings made less than the threshold apart
   (ten minutes unless changed), with the same antenna and settings, are
   merged into one radargram. The timeline shows one row per radargram:
   click a gap inside a row to split it there, or the box at the start of
   a row to join it to the one before. Click a recording, there or on the map, to see at the right what it
   is, to join its radargram with the one before or after it, or to not
   use it. A join you make holds whatever the threshold, even with **Never
   merge**, and its gap is drawn solid rather than dashed; click it to undo
   it. The map shows the tracks in the same colors. Above the timeline,
   each antenna the recordings name is listed with what its name is read
   as, and a column for each value that describes an antenna (frequency,
   separation, sampling frequency). Give one there where the files do not
   say it, or say it wrongly: it applies to every recording with that
   antenna, before they are merged and named, and is kept with each
   radargram's raw data, so processing it later uses it too. A recording
   whose antenna gives no frequency is left out until one is given, and
   likewise one whose files do not record the sampling frequency (VIRL).
   Below the table, every other value is given for the whole upload, to
   each recording it applies to, as in the dialog above. The date of
   IceRadar, pulseEKKO and VIRL recordings, whose positions record only
   the time of day, is shown up front when a recording cannot be read
   without one. It is one date for the whole upload, so add the recordings
   of each day separately, or upload a sidecar with each recording.
3. **Name them** with an id pattern and a display name pattern, as
   `ridal batch-process --id-pattern` takes them (see
   {doc}`cli`), and type over any single one. An id that already exists in
   the project is refused; choose another. Choose the catalog group they
   all go in: one that exists, a new one, or none.
4. **Choose what happens next**: process them now with a processing
   profile, put them in a profile to process later, or keep only the raw
   data for someone to process one by one. Raw data that is not processed
   yet is listed on the Processing page, where it can be processed or
   deleted.

The bar at the bottom says what is still missing, and its button stores each
radargram's raw data in turn. If it stops halfway,
what was stored stays, listed on the Processing page as not processed yet,
and planning again reports those ids as taken.

## Figures

**Download → Figure…** in the viewer makes an annotated figure of the
radargram: a part of it, with axes, ticks and labels, and the picks and
derived layers you choose drawn over it. It needs the `derived` download
scope, as the rendered image does.

- **Extent.** The dialog opens on what the viewer shows. **Current view**
  takes it again, **Draw rectangle** closes the dialog until you drag a box
  on the radargram (a banner on the map says so; Escape or **Cancel**
  stops), and **Whole radargram** takes all of it. The four fields show the
  extent in the axis units and can be typed into. In the topographic view
  the figure is of the corrected view, in elevation, and the top may be
  typed above the highest surface to leave room above the radargram.
- **Size.** The width is the whole figure's, labels included, in
  centimeters, inches or pixels, at the DPI given; the height follows from
  the extent and the horizontal scale, which starts at the viewer's.
- **Axes and style** are those of a figure spec (see {doc}`rendering`):
  units, tick spacing and anchor, titles, font size, colors, and a
  transparent background. **x zero at** and **Count x labels down**
  relabel the x axis from another zero point, **Mirror left to right**
  flips the figure, and **Halo** draws an outline around the labels, ticks and frame.
  **Radargram** off draws only the layers.
- **Layers.** Off until **Show layers** is ticked. **Picks** lists the
  contributors whose picks you may see,
  with a box per layer they picked (and one for lines with no layer);
  **Derived** lists the derived layers. Each group has its own line width
  and opacity, and picks are drawn over the derived layers. Picks that
  cannot be carried to this revision are drawn as stored, as the viewer
  draws other contributors' picks (dashed there), and the dialog says so.
  Lines that run past the edge of this revision are cut where they cross
  it.

The preview is the figure itself, rendered smaller, and follows the
controls as they change; for an extent of more than a few million samples
it waits for **Update preview**. **Download** writes PNG or SVG, and
**Download spec**, at the left, the figure spec as JSON, to draw the same figure again
with `ridal render --figure`, `ridal.render` or the API.

The dialog remembers its settings in this browser for the next figure in
the project, and the extent for this radargram until the tab is closed.

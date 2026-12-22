# GUI design

Rules for anyone changing Ridal's browser GUI, so that a new page looks and
works like the others.

## The idea

Ridal is a tool that people sit with for hours, so it is built like a desktop
program: menus, a toolbar, docks at the sides, and a bar at the bottom. It is
dense, plain and quick to scan. The radargrams and the maps are the colourful
part, and the program around them stays grey.

Every component is shown on one page. It is served by any running Ridal at
`/static/components.html`, and `src/server/assets/components.html` can also be
opened straight from the source tree, which shows a change to `ui.css` without
building anything. Look there before making something new.

## Where things go

| Place | What belongs there |
|---|---|
| Menu bar | Where you are, and every action that is not used all the time. |
| Toolbar | Tools, and what is turned on and off while working. |
| Left dock | What is drawn (layers, display settings), or the sections of the page. |
| Middle | The radargram, the list or the form. |
| Right dock | What is chosen: read about it, and change it. |
| Bottom bar | What is under the cursor, or whether everything is saved. |

- **Lists** are in the middle, and the chosen row is changed in the right
  dock. A row does not turn into a form.
- **Large dialogs** have the result on the left, the settings on the right and
  the actions along the bottom. Small ones ask one question.
- **Sections of a page** (settings, Processing) are chosen in the left side,
  one at a time: a `section[data-page]` for each, a `data-page-link` to it,
  and `RIDAL.pages`, which keeps the one shown in the address and makes the
  list that stands in for the left side on a phone.
- **A phone** gets the same parts one at a time, chosen with tabs (`data-tabs`
  and `data-tab`). It has to work, but the desktop comes first.
- **A side that is in the way can be closed** with a button in the toolbar
  (`data-toggle-side`), and a panel in it folded (`data-fold`). Parts that
  take turns in one side have tabs (`data-panes` and `data-pane`). The browser
  remembers all three.
- **Nothing moves the radargram** but the person looking at it. What comes and
  goes takes the place of something else, as the tools for a selected line do
  in the viewer's toolbar.

## Actions

- **At most one main button is in sight**, and it is what the page or dialog
  is for. The others have no outline or fill until the pointer is on them.
- **A click shows at once.** Nothing fades or slides, and a button looks
  different when the pointer is on it, when it is held down and when it is on.
- **Name the action**, not "OK" or "Submit". An action that asks for more
  first ends in "…".
- **Red text means that something is removed.** It is never the main button.
- An icon comes with a word, except where there is no room for one on a phone.
- In text, tables and docks, an action is a link (`ui-link`), not a button.

## Saving

- **A page has one save bar**, and its buttons show only when something is
  unsaved.
- What cannot wait, such as removing a member, applies at once, and the page
  says so.

## Words

- A setting says what it follows when it is left alone, and has a way back to
  that beside it once it does not.
- Help is one line under the name of the setting. What needs more belongs in
  this documentation, with a link.
- Options that few people need are folded in (`ui-more`), under a name that
  says what they are rather than "Advanced".
- A message says what happened, then what to do about it, and is beside what
  it is about.

## Colour

- **One colour, the blue-green, means "you can act on this" or "this is
  chosen".** It is not decoration.
- **Orange is the cursor**, its place on the map, and "not saved yet".
- Red, yellow and green are for removing or failing, for what needs a look,
  and for what is done.
- Layers have the colours people gave them, shown in a small square. Colour is
  never the only sign of something.

## Rules for the code

Tests check these, in `src/server/ui_tests.rs`:

- Classes in `ui.css` start with `ui-`, and its rules apply only inside
  `.ui`, which every page's `<body>` is.
- Colours are tokens with a light and a dark value, at the top of the file. A
  rule does not have a colour of its own.
- There are no transitions or animations.
- Text has a contrast of at least 4.5 to what is behind it in both themes, and
  outlines have at least 3.
- Every component has an example on the component page, and every `ui-` class
  that a page uses exists.

And these are for whoever writes and reviews a change:

- An element without a class looks like the component it stands for, so what a
  script builds with a bare `button`, `select` or `table` matches the rest. A
  form's submit button is its main action, and the class `danger` marks a
  button that removes something. Do not style them again for one page.
- A page's own CSS, in `app.css`, only places things. If it needs a new look
  for a button, a field or a table, that is a new component or a mistake.
- A component is one class, with variants after `--` and its parts after `__`,
  as in `ui-button--main` and `ui-dialog__foot`.
- Sizes of what is clicked come from `--ui-tap`, which is larger on a
  touchscreen.

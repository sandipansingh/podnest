# Look

Picked by the owner on 31 December 2026: the **Dock** logo, in **black and white**, on a black theme.

| File | Use |
|---|---|
| `tokens.css` | Every color, font and corner size. Use these names, never a color code |
| `logo/logo-white.svg` | Logo with the name, on black |
| `logo/logo-black.svg` | The same, on white paper or a white page |
| `logo/mark-white.svg`, `logo/mark-black.svg` | Only the symbol |
| `logo/favicon.svg` | Browser tab. White on its own black tile, so it shows on light and dark tab bars |
| `logo/app-icon.svg`, `app-icon-180.png`, `app-icon-512.png` | Phone home screen and app icon |

## Rules

- The theme is dark only. There is no light theme.
- Color means status: Live, Building, Failed, Asleep. Always show the word too.
- Buttons have the color of what they do: red deletes or cannot be taken back, amber interrupts
  something that runs, green starts something, white is the main thing otherwise, and the rest is
  plain. One solid button per window or part of a page; in rows use the `-soft` looks. A test
  (`src/ui/buttons.test.ts`) finds a Delete, Stop or Deploy button with the wrong look.
- Keep clear space around the logo of at least a quarter of its height. Do not recolor or tilt it.
- The fonts are Inter Tight and JetBrains Mono, both under the SIL Open Font License. The dashboard
  must ship them itself, with their license files, and never load them from Google. The name in the
  logo is already drawn as shapes, so the logo needs no font.

## Pages

Dashboard pages are not designed here. For each page, find reference designs, show them to the
owner, and build only what they choose.

What they chose on 31 December 2026 is built as shared parts in `src/ui`. Use them, and do not draw
your own box, table, tab or label: `Screen`, `Trail`, `Tile`, `Tabs`, `Choices`, `Status`,
`StateLine`, `Table`, `Tools`, `List`, `Section`, `Cards`, `Facts`, `Meter`, `Checklist`,
`SidePanel`, `Window` and `Steps`. The project page (`src/areas/projects/ProjectPage.tsx`) is the
example to follow.

- Layers go from dark to light: `page`, `panel`, `raised`, `selected`. A card on the page is
  `raised` with a `line` around it and `shadow-card`. What lies over the page has `shadow-over`.
- Icons come from `lucide-react`, 16 px. The marks of products, such as PostgreSQL or GitHub, come
  from `simple-icons` through `Tile`. They keep their own color. Nothing else has one, except a
  status and some buttons.
- Every hover and focus is visible. A text field or dropdown in use only gets a lighter ground, no line around it. Dropdowns open our own menu, never the system's. Nothing moves for people who asked for less motion.

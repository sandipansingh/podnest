# Dashboard

React, built into plain files that `podnest-server web` sends. `make dev` runs it with live changes.

- **Add an area or a screen:** make `src/areas/<area>/index.tsx` and export `area` from it. It is found
  by itself, so there is no list to edit. `src/areas/projects` is the example. The options are in
  `src/areas/index.ts`.
- **Talk to the API:** `api.useQuery('get', '/projects')` and `api.useMutation('post', '/projects')` from
  `src/api/client.ts`. The types come from `src/api/openapi.json`, which `make api` writes.
- **After a change:** `queries.invalidateQueries({ queryKey: ['get', '/projects'] })`.
- **Show data with `<Load>`** from `src/ui`. It covers loading, errors and routes that are not built
  yet, which show "Planned".
- **Hide what someone may not do** with `useCan()` from `src/api/access.ts`. The server still decides.
- **Before something risky** show `<Confirm>`, and after a change call `offerUndo('My Shop was
deleted.', answer)`. Both are in `src/ui/changes.tsx`.
- **A tab on the page of an app or project:** export `tab` from `app-tab.tsx` or `project-tab.tsx` in
  the area's folder. The type is in `src/areas/projects/tabs.tsx`.
- **Colors and fonts:** only the names in `design/tokens.css`, such as `bg-panel` and `text-muted`.
  Color is only for a status, together with its word.
- **No code or fonts from other sites.** The page's content policy blocks them, and also code or
  styles written into the HTML.
- **Tests:** `npm test` for functions, `tests/e2e` for screens in a real browser (`make e2e`).

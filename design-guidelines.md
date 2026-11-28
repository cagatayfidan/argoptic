# Design Guidelines (Argoptic)

Scope: how and when to use the shared design system in both the main app shell and plugin UIs. For *why* shadcn/ui is mandatory and how plugin UIs are technically sandboxed/served, see `architecture-notes.md`'s "Design system" entry and section 4.4 — this file does not repeat that, it covers component selection, layout, spacing, and accessibility.

## Stack (established in PR #11)
- shadcn/ui CLI, **Base UI** primitives (not Radix), style preset `base-nova`, base color `neutral`, Tailwind v4 (CSS-first config — theme tokens live in `src/index.css` via `@theme`, there is no `tailwind.config.js`).
- Path alias `@/*` → `src/*`. shadcn primitives live flat under `src/components/ui/` (one file per primitive, exactly as scaffolded by `npx shadcn add <name>` — don't hand-edit beyond what the CLI diff produces). App/feature-level composed components go in `src/components/` (not `ui/`); shared hooks go in `src/hooks/`.
- **Never hand-roll Tailwind classes to imitate a primitive that already exists in the shadcn catalogue** (e.g. a bare `<input>` styled manually to look like `Input`). If a screen needs a text field, run `npx shadcn add input label` and use `<Input>` + `<Label>` — this keeps every surface's look centralized in one file instead of duplicated ad hoc per-screen.

## Component quick-reference
- **Metrics / info panel:** `<Card>` with
  ```
  <CardHeader><CardTitle>…</CardTitle><CardDescription>…</CardDescription></CardHeader>
  <CardContent>…numbers/chart/table…</CardContent>
  ```
  `CardTitle` = panel/metric name, `CardDescription` = one-line context (unit, time range) — not secondary data. Use `CardFooter` only for an action row (e.g. "View details"), never to hold more data.
- **Any clickable action:** `<Button>`. `default` for the primary action in a view, `outline`/`secondary` for secondary actions alongside it, `ghost` for icon-only toolbar buttons, `destructive` only for irreversible actions (delete, uninstall plugin) and always paired with a confirmation step.
- **Any text input:** `<Input>` + a visible `<Label htmlFor="…">`. Placeholder text is a hint, never a label substitute — it disappears once typing starts and isn't a reliable accessible name for assistive tech.
- **Dense/log/stream data** (future plugin metrics, logs panels): plan on `<Table>` for tabular/sortable fields, or a virtualized list inside a `<Card>` for append-only logs. Neither exists in the component set yet — raise it with `design-system-engineer` before the first data-dense screen ships rather than improvising a bespoke layout.

## Accessibility baseline
- Base UI (like Radix) gives correct keyboard navigation, focus management, and ARIA roles for free on interactive primitives (`Dialog`, `DropdownMenu`, `Tabs`, etc.). Don't replace a primitive's built-in keyboard handling with custom `onKeyDown` logic — if a primitive seems to be missing an interaction you need, that's a `design-system-engineer` task, not something to patch around in feature code (patching around it silently loses the ARIA semantics Base UI was giving you).
- Every icon-only `<Button size="icon">` needs an `aria-label` — an icon alone is not an accessible name.
- Don't introduce a new visual primitive outside shadcn's catalogue without flagging it to `design-system-engineer` (and the user) first — compose existing primitives before reaching for something new.

## Open watch items (non-blocking, from PR #11 review)
- `src/lib/utils.ts` re-exports `cn` from the third-party npm package `cn` rather than a local `clsx` + `tailwind-merge` implementation. That's fine as today's shadcn CLI default; if merge behavior ever needs customizing, inline it locally instead of patching the dependency.
- Base UI is newer than Radix UI. If a needed primitive turns out to be missing/immature in Base UI, that's a signal to re-raise the Base-UI-vs-Radix choice explicitly, not to quietly fall back to raw HTML/manual styling in one screen.

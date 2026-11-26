# Burrow: the working library

Burrow is a visual reference shelf for editors and designers. The grid is a contact sheet: thumbnails carry the colour, and each one keeps its actionable palette strip. The app shell makes room for looking, comparing, and finding an item again.

- **Colour:** Mist `#F3F4F8` for the workspace, Porcelain `#FCFCFE` for raised surfaces, Slate `#222432` for ink, Iris `#5846B6` for focus and primary actions, Graphite `#181B24` for the dark workspace, and Lavender `#BBAEF6` for dark-mode emphasis.
- **Type:** Instrument Sans for titles, controls, and captions. Fraunces stays on the Burrow wordmark; timecodes use tabular numerals.
- **Alignment:** left-align names and captions and align the two toolbar rows and gallery to the same edge. Keep media centred within its frame. Board counts align to a consistent right edge.

```
| Burrow             | All references     876              [Add link] [Add files] |
| All references     | [ Search library                       ] [Source] [Sort] [▦ ≡] |
| Dismissed          | [       frame       ] [       frame       ] [       frame       ] |
|                    | [ colours           ] [ colours           ] [ colours           ] |
| Boards         [+] | title and context    title and context    title and context     |
| [art] Board     35 |                                                                  |
|                    | Viewer: [name, source]                       [index] [⛶] [×]    |
| X bookmarks       |         [‹        contained media and playback controls      ›] |
| Files    Appearance|         [frame tools] [Snapshot] [Clip]      [Download] [Delete] |
```

Considered starting with a data table and a sidebar full of filters. That would serve filenames and dates but bury the thing people collect. The contact sheet stays the default; a compact list shares the same order and selection for scanning names. Replaced the old warm-paper-and-serif treatment in the working area with cool surfaces and a simpler type hierarchy. Retained the arch mark, serif wordmark, real board covers, and per-reference colour strip to keep the app recognisable. No decorative statistics, cover hero, or card entrance animation.

Keep reversible viewer navigation instant. Use a small press response on controls and leave search and keyboard stepping immediate. Treat clipping as a tool surface inside the viewer: keep the media, timestamps, and save/return controls reachable in a normal window. Put infrequent actions, including link entry and X setup, in focused dialogs.

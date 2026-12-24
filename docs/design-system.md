# DefComm Calendar visual system

DefComm Calendar follows the same visual language as the current DefComm Meet application. The Calendar product can have its own information architecture, but it must not introduce a competing brand palette or typography system.

## Brand tokens

| Token | Value | Use |
|---|---|---|
| Main background | `#111211` | App canvas, page backgrounds |
| Primary surface | `#171b17` | Authentication and modal surfaces |
| Raised surface | `#191b19` | Cards, dropdowns and console panels |
| Deep input surface | `#11140f` | Form controls |
| Primary accent | `#85AB20` | Primary actions, selected states, progress |
| Accent hover | `#9AC42B` | Hover and active emphasis |
| Soft accent | `#BFD88A` | Links, supporting emphasis and icons |
| Bright accent | `#D9F0A5` | Strong accent text on dark surfaces |
| Main text | `#F7F8F2` | Headings and primary content |
| Muted text | `#A6AD9C` | Secondary descriptions and metadata |
| Borders | `rgba(255,255,255,.09)` | Subtle dividers and card outlines |

## Typography

Use Geist / Geist Sans when available, followed by the system UI stack. Use a restrained heading weight and slightly negative heading tracking. Use monospace only for API keys, code, IDs and technical output.

## Components

- Primary buttons use the lime accent with dark foreground text.
- Secondary and outline buttons use transparent or charcoal surfaces with subtle white borders.
- Cards and dialogs use charcoal/olive surfaces, not white cards.
- Inputs use `#11140F`, light text and a lime focus ring.
- Selected calendar dates use the lime accent; event colours remain user-customizable but should default to `#85AB20`.
- Success, warning and error states retain semantic colours, but their backgrounds must stay dark and low-contrast enough not to compete with the primary accent.
- Use consistent 12–16px control radii and approximately 20–24px radii for larger authentication surfaces.
- Preserve keyboard focus indicators, readable contrast, reduced-motion preferences and responsive layouts.

## Implementation

The global token and component layer is in `apps/web/src/app/globals.css`. Keep theme colours in the token layer and prefer component classes over adding new one-off colour literals. The `apps/web/src/app/layout.tsx` sets the browser theme colour to `#111211` and dark colour scheme.

When the DefComm Meet design system changes, update this document and the Calendar token layer together.

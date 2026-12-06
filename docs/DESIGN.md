# Sky visual system

The visual direction uses dark space, a warm horizon and restrained gold accents. The primary mark is a gold, custom-drawn **SKY** wordmark. The Y has curved upper arms and an elongated downward ray that forms its stem. A narrow star glint sits above the fork on the same vertical axis, with its lower point inside the fork. The Y and glint form one integrated silhouette, following the supplied visual reference. The local prototype artwork and wordmark are original SVG/CSS, not a copied screenshot.

| Token | Value |
| --- | --- |
| Void | `#06070a` |
| Deep space | `#11131a` |
| Orbit | `#1f2430` |
| Planet | `#2e3646` |
| Starlight | `#eae3d6` |
| Solar | `#d4a76b` |
| Flare | `#f9dca9` |
| Accent | `#ffd77a` |

`site/assets/sky-logo.svg` is the shared, font-independent wordmark for the README, local prototype and research navigation. `site/assets/sky-icon.svg` is its optically adjusted dark tile for small browser icons, retaining the full SKY name and the Y-and-glint silhouette. Keep the proportions, the gap inside the fork and clear space around the mark. The long lower ray is part of the Y; do not attach a separate five-point star to either arm.

The central glint uses a distinct warm-white core (`#fffef5`), fading through pale champagne into gold. Two soft amber halos sit behind its sharp outline. The letterforms retain their gold finish. Keep the glow static and confined to the glint so the fork and long Y stem remain clearly defined.

Inter is the interface typeface; JetBrains Mono is used for technical labels and terminal content. Locally bundled font licenses and source hashes are in `site/assets/`. Reduced motion, keyboard focus, semantic sections and responsive layouts are supported.

The terminal is labeled illustrative. Promotional numbers, price claims, waitlist forms and fabricated usage counters are omitted until independently supported. Platform statuses describe the actual isolation backend.

From the repository root, run `python3 -m http.server 8080 --bind 127.0.0.1 --directory site` and open `http://127.0.0.1:8080/`. The local prototype links to the public repository for documentation and to the release for downloads.

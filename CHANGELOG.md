# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.0.0-alpha.2] - 2027-01-01

### Added

- **Split-pane browsing:** Each split pane renders independently with responsive layouts that follow pane resizes, and pointer and scroll input stay scoped to the pane under the cursor.
- **Browser identity property:** Pages, workers, and replays now expose `navigator.appVersion`.

- **Video on web pages:** Pages play MP4 (H.264) and WebM (VP9) video, also inside embedded frames and on pages without scripts. Each video is decoded in its own sandboxed process, and long files load in parts. Autoplay, looping, seeking, posters, playback events, and error reports follow the web standard. Videos outside the visible area keep their time and events, and use no decoding or drawing time.
- **Sound on web pages (Linux):** Videos and audio files play with sound. AAC, MP3, Opus, Vorbis, FLAC, ALAC, and WAV work. Volume, mute, seeking, and playback speed follow the web standard, and the picture stays in step with what you hear. The voice keeps its pitch at other speeds. A page can play sound on its own after your first click or key press on it. Sound in the macOS and Windows windows does not work yet.
- **Streams on web pages:** Video sites that send a film in small parts now play with picture and sound (Linux for sound). The page can change the quality while it plays, jump to another time, add data late, and join parts with different times. When the data runs out, the video waits and goes on by itself. MP4 (H.264, AAC, MP3, Opus, FLAC) and WebM (VP9, Opus, Vorbis) streams work. AV1 does not work, and pages learn that before they choose a format. A stream can keep 150 MB of picture data and 12 MB of sound data, and drops played parts first.
- **Short sounds of a page:** `new Audio(address)` works. The sound plays to its end, also when the page keeps no reference to it.
- **Facts about video pictures:** `requestVideoFrameCallback` tells a page about each new picture, and `getVideoPlaybackQuality` counts shown and skipped pictures.
- **Mouse hover on web pages:** Pages react to the mouse in the window. Menus open on hover, `:hover` styles apply, and scripts get the standard pointer and mouse events, also inside embedded pages from other sites. Moving the mouse over a page does not take it from an agent.
- **Complete keyboard input:** Pages get key presses, characters, and releases with the standard key codes and modifier keys. Arrow, Page Up, Page Down, Home, End, and Space scroll the page, Shift+Tab moves back, and Ctrl+V pastes text into a page field.
- **Windows that pages open:** `window.open` and links that open a new window now open a real tab. The page and its new tab can exchange messages, change each other's address, and close the tab, so sign-in windows of other sites work. A page can open a tab only right after a click or key press. The two pages cannot read each other's documents, even on the same site, and cannot pass each other a `MessagePort`.
- **Referrer:** Requests and `document.referrer` name the page that they come from, within the limits of the page's referrer policy.
- **Autofocus:** A page can put the caret into a field while it loads, with the standard `autofocus` attribute. The focus that a script sets during the first load is kept.
- **Faster drawing:** Blur filters, inline SVG shapes, and text in large web fonts take much less processor time, with the same pixels.

- **Rich text editors:** Comment boxes, mail, and document editors in web pages work with the keyboard and with their tool bars. Typing, Enter, Backspace, lists, headings, bold, links, and alignment give the same document as in Chrome. Undo and redo work in editors and in text fields. The caret is visible, also in an empty editor, an empty line, and a field in an embedded frame.
- **Selecting text on a page:** Drag, double-click, triple-click, Shift, and the arrow keys select page text, and the selection is visible. Pages get the matching selection and `dblclick` events.
- **Pages know when you look at them:** A page learns when its tab goes to the background, when other windows cover the browser, and when the keyboard focus leaves the page. It gets the standard visibility and window focus events, also inside embedded frames, and hides its caret while keys go elsewhere.
- **Mouse cursors of the page:** The cursor is a hand over links and an I-beam over text and text fields. A page can choose its own cursor, or hide it, with the CSS property `cursor`.
- **Selecting past the edge:** A page, a scrollable area, or a frame scrolls while a selection is dragged out of it.
- **Middle-click paste on Linux:** Text selected in a page goes to the primary selection, and a middle click in a text field pastes it. A password never goes there.
- **More ways to open a tab:** Ctrl+Enter opens the focused link in a tab behind the page. Ctrl+click on a submit button sends its form to a new tab.
- **Tab key order:** The Tab key follows the order of the page and its `tabindex` numbers, skips hidden elements, starts at the last click, and goes into and out of embedded frames. A group of radio buttons is one stop, and the arrow keys choose a button in it.
- **Blinking text caret:** The caret blinks in text fields and rich text editors, and stays on while you type. Selected text and read-only fields show no caret.
- **Focus ring:** The element that the Tab key reaches shows a ring. A mouse click shows no ring, except in a text field. A page can choose its own ring with `:focus-visible` and `outline`.
- **Dialogs and popovers:** A modal dialog of a page stands in the middle above everything, keeps the Tab key inside, and blocks the page behind it. The Escape key closes it, and the focus returns to the element that had it before. A popover closes on a click elsewhere or on Escape. Buttons can open and close both without a script. Pages get the standard events for each step, and can choose how a dialog closes with `closedby`.
- **Download folder:** Downloads of the desktop browser go to your Downloads folder, or to the folder that you choose in the settings. Before, they went to a temporary folder that a restart can empty. The number of parallel downloads and "Ask where to save" now work too.
- **Saving files:** The page menu has "Save link as" and "Save image as", and both ask where to put the file. Alt+click saves a link. Links with the `download` attribute, and files that a page makes itself, go to the downloads. `browser.downloads` can save an address from a tab with the cookies of its profile.
- **Scroll bars:** Pages, scrollable areas, text areas, and embedded frames show a scroll bar over their content. Drag it, or press beside it to move by one page. A page can color, narrow, or hide its scroll bars with `scrollbar-color`, `scrollbar-width`, and `::-webkit-scrollbar`. Pictures for agents show no scroll bars.
- **Right click and the other mouse buttons:** A right click opens a menu that fits the place: a link, an image, selected text, a text field, or the page. A page can show its own menu instead. The Menu key and Shift+F10 open the same menu. A middle click or Ctrl+click opens a link in a new tab behind the page, and the Back and Forward buttons of a mouse move in the history. Pages get the standard events for all buttons.

- **Moving pages:** CSS transitions, `@keyframes` animations, and `element.animate()` now move on the screen, also inside embedded frames and on pages without scripts. An element runs every animation of its list, and `linear()` easing works. Pages get the standard events when an animation starts, repeats, ends, or stops, and can pause, reverse, and seek it with `getAnimations()`.

### Changed

- **Clean server shutdown:** `browsr serve` stops cleanly on `SIGTERM` and removes temporary transfer directories on exit.
- **Faster CPU rendering and compositing:** CPU rasterization and window compositing use less processor time.
- **Pages fit the window:** Pages are laid out at the real size of the window and follow each resize, including embedded frames, media queries, and `resize` events. Without a window on screen, `browser.windows.resize` also sets the page size.

### Fixed

- **Default session capabilities:** `browsr serve` with default flags automatically allows negotiated session capabilities (such as `browser.open`).
- **Faster benchmark exit:** `browsr bench-url` exits immediately without waiting for the two-second renderer shutdown timeout.

- **Lost page requests while loading:** Videos, WebSocket connections, and page databases that a page starts right after its first `fetch()` answer now work. Before, the browser dropped those requests, and the page waited forever.
- **Turned and scaled boxes:** A box with `rotate()` or `scale()` stays at its place and visible, also at the edge of a frame. Before, it moved away from its place, and the page or frame got extra scroll height.
- **Styles that a script adds:** Setting one style of an element no longer damages an embedded image in its `style` attribute. `element.animate()` leaves that attribute alone.
- **Faster frames of other sites:** The browser no longer copies the whole document of such a frame for each picture.
- **One broken script no longer stops a page:** An exception in a script, an event handler, a timer, or an animation frame goes to `window.onerror` and to the console. The other scripts and handlers still run, as in Chrome.
- **Custom elements:** A page component hears when it leaves the page, when it moves, and when an observed attribute changes. It hears of this before the method that made the change returns.
- **Order of callbacks:** `queueMicrotask` callbacks and promises run in the order in which the page queued them, without a limit on their number. An `onclick` style handler runs at the place where the page set it, between the other listeners.
- **Listeners on other objects:** `addEventListener` works on page databases, `FileReader`, `AudioContext`, `document.fonts`, and `screen.orientation`. Before, a listener on a page database or a drawing canvas without an element made that object fail. `FileReader` sends all its progress events, and an audio context tells when its state changes.
- **Memory of long sessions:** An element that a page removed is freed, also when a listener of the element refers to it. Before, such elements stayed forever, and a page that ran for long stopped with the error "maximum total event listeners exceeded".
- **Images without a reference:** An image that a script loads in the background always gets its `load` or `error` event. `setAttribute("src", …)` with an embedded image also sends it.
- **Page databases:** A transaction completes after the results of all its requests. Before, it completed too early.
- **Load event:** The `load` event waits for images, style sheets, scripts, and embedded frames, also when a script adds them, and also inside frames of other sites.
- **Lost messages between frames:** A message that a page sends to a frame of another site while an image, a style sheet, or a script arrives is no longer lost.
- **Scroll boxes:** A box with `overflow-y: hidden` or `auto` and a visible `overflow-x` now scrolls on both axes, as the standard says. Margins of empty blocks at its end no longer add extra scroll height.
- **Style sheets load once:** A page requests each of its style sheets once. Before, it requested them twice.
- **Menus over embedded frames:** A menu, dialog, or scroll bar of a page lies over an embedded frame and takes the clicks there, also when the frame comes from another site. Before, the frame covered it. Frames without a background show the page behind them, frames follow round corners and scrollable areas, and frames inside frames of other sites appear.
- **Attributes set again:** Mutation observers and custom elements hear about an attribute that a script sets to the value it already has. Removing the last class of an element leaves an empty `class` attribute.
- **Frames inside frames of other sites:** They take clicks, keys, the wheel, and the Tab key. The Page Down, Space, and arrow keys scroll the frame that has the focus. Shift+Tab goes backward into a frame of another site. Such a frame no longer stops the downloads of the page.
- **Edges of the window:** Images, videos, gradients, borders, and round corners keep their shape when they are partly scrolled out of the window. Before, they were squeezed into the visible part.
- **Scrolling in text areas:** The wheel scrolls a long text, the view follows the caret while you type, and Page Up and Page Down move through it. Pages can read the full height of the text, so message boxes grow while you type.
- **Text in form fields:** Text areas wrap between words, also the text that a page puts there first, and the arrow, Home, and End keys follow the lines that you see. Fields use the line height, alignment, letter spacing, and repeated spaces of their text, so the caret and clicks match it and tall letters are no longer cut off. Scripts can read the first text of a text area.
- **Form controls:** Fields and buttons stand on the text line around them and no longer take over its color, weight, or spacing. A submit or reset button without a label shows the standard one, and `<input>` buttons are as wide as their label.
- **Very large windows:** A page shows in a window of 4K size. Before, a picture of more than 16 MiB did not reach the window. Showing any picture of a page or a video also takes less processor time.
- **Sizes that scripts read:** A script that changes a page after measuring it, and measures again later, now gets the new sizes. Before, text added to an empty box, a changed image size, or an opened details section still gave the old size in some cases.
- **Downloads that need a sign-in:** A download sends the cookies and the referrer of its page. A link, a form, or an embedded frame that leads to a file saves it, and the page stays. The browser no longer asks the server twice for each address, except for a file that is larger than any page.
- **Embedded frames that load a new page:** A frame shows its page until the next one arrives, as in other browsers. Before, it went blank at once. A link or a script that opens a page of the same site in a frame now shows that page and sends the `load` event. A file that the sandbox of a frame refuses is no longer shown as text.
- **Hover and focus state in scripts:** `matches()`, `querySelector()`, and computed styles now follow the mouse and the focus. `::before` and `::after` parts now react to `:hover`.
- **Areas marked `inert`:** Elements in an `inert` area no longer take the focus, and a click there goes to the element behind it.
- **Hover and focus colors in embedded frames:** A frame inside a page now shows its own styles for the element under the mouse and the focused element.
- **Focus in web components:** Pages see the component itself as the focused element, and a component can ask which of its own elements has the focus.
- **Responsive window during slow pages:** The window opens at once and stays usable while a page loads or runs a long script. Other tabs keep working, and a tab closes on the first click.
- **Connections opened while a page loads:** A WebSocket that a page opens during loading now connects. Such connections were dropped before.
- **Error pages from a site:** A page that a server sends with an error status, such as 404, is shown.
- **Images requested once:** A page no longer fetches the same image two times.
- **Sound permission after a click:** A page can start a video with sound after the first click. Before, it needed an earlier attempt to play.
- **Editing text in page fields:** A click puts the caret at the letter under the mouse, and the caret and the selection are visible. Typing goes to the caret, and typed text replaces the selection. The arrow keys, Home, End, Delete, and Ctrl+A work, Shift selects, and Ctrl works on whole words. Tab selects the text of the next field. Ctrl+C and Ctrl+X put the selected text of a field on the system clipboard, except from password fields. Pasted text keeps its line breaks in a multi-line field.
- **Space bar in web pages:** Spaces typed into a page field are no longer lost. A key that the page cancels types nothing, and shortcuts such as Ctrl+C no longer type their letter.
- **Real and scripted events:** Pages can tell user input from events that a script made (`isTrusted`).
- **Lost page requests:** A page could stop loading at random when it asked for a frame, a script, or data at the moment another page finished. After a script moved the tab to a new page, that page's first requests could get lost the same way.
- **Text in other scripts:** Characters that the page font lacks, such as Chinese, now use the fonts installed on the computer. Pages showed empty boxes before, because their isolated process could not reach the font files. That process still cannot open any file.
- **Pages that stood still:** A page that an agent opened with Back, Forward, or Reload now always runs its timers. A redirect that a page starts while it loads is no longer lost on a busy computer.
- **New page after a link:** A page opened from another page no longer shows the old page or misplaced text.
- **Back and Forward inside a page:** Pages that change their address without a new load, such as web apps, now work with the Back and Forward buttons, the address bar, and agents. `history.back()` also reaches the page before. The page gets back its saved state and scroll position, also when it has to load again, and a page can add any number of entries.
- **Reload of a page that answers a form:** The browser asks before it sends a form again on Reload, Back, or Forward. Before, it silently loaded another page. Agents get an error that explains the step, and can agree with the new `resubmit` parameter of `browser.navigate`. That needs the permission to act on pages.
- **Addresses that do not load:** The window shows why an address did not load, such as a wrong name, no network, a slow server, or an invalid certificate. Before, the tab stayed blank or kept the old page. Reload tries the address again, and Back returns to the page before without loading it. The tab list for agents has the reason in `load_error`.
- **Enter key in dialogs:** Enter now confirms a dialog, such as saving a bookmark or creating a profile. Before, it closed the dialog and did nothing. Dialogs that delete data or send a form again open on Cancel, so Enter alone never confirms them.
- **Scrolling areas inside a page:** The mouse wheel, the keyboard, and agents now scroll lists, side bars, and code boxes that have their own scroll area. When an area is at its end, the page around it scrolls. Scripts can move these areas too, and sticky headers stay in place inside them. Before, their hidden content was out of reach. Pages that hide their overflow no longer scroll into empty space.
- **Hidden elements come into view:** The Tab key, page scripts, and agents now scroll an element into view when they focus or use it. This works in scroll areas, in iframes, and under sticky headers. Before, an agent got an error for a button that was scrolled out of its list. Pages can ask to keep their position with `preventScroll`.
- **Copy buttons on web pages:** A "Copy" button on a page now puts its text on the system clipboard. Before, the button said that it worked, but the text stayed inside the page. A page can do this only after you click or press a key in it, and only from the tab in front.
- **Copy, cut, and paste in web apps:** Pages get the `copy`, `cut`, and `paste` events, so editors can handle the clipboard in their own way. Ctrl+C and Ctrl+X also work on text that a page selected outside of a form field. Long pasted text arrives as one piece.
- **Standard event types:** `TransitionEvent`, `ProgressEvent`, and `CloseEvent` now exist in pages. Clipboard and text composition events have the standard methods, such as `preventDefault()`.
- **Mouse below a short page:** Clicks and moves in the empty part of the window below a short page now reach the page.
- **Drags that leave the page:** A page now learns when you let go of the mouse outside of it. Before, it still saw the button as pressed.
- **Wheel events:** Pages get the `wheel` event and can use it for their own zoom or pan.
- **Scrolling and page scripts:** Pages now know how far you scrolled. They get `scroll` and `scrollend` events, the right scroll position, and the right element positions, also inside embedded frames. Mouse events have `pageX`, `pageY`, `offsetX`, and `offsetY`. Before, scripts always saw an unscrolled page.
- **Endless lists and lazy loading:** `IntersectionObserver` reports when an element comes into view and when it leaves, with thresholds, margins, and scrolling areas. Before, it reported every element as visible once, so lists stopped after their first part.
- **Editing events:** Editors get `beforeinput` and `input` events that describe the change, and can cancel it.
- **Layouts that follow the size:** `ResizeObserver` reports each new size of an element, for all box types. Before, it reported once and then never again, so panels and charts kept their first size.
- **Change records:** `MutationObserver` reports every kind of change with all its details, also changes that the parser and an editor make.
- **Missing text beside blocks:** Text that stands directly next to a paragraph, list, or other block in the same element is now drawn. Before, it left an empty space.
- **HTML from a page:** `innerHTML` and `outerHTML` escape text, keep comments, and write elements such as `<br>` without an end tag. Before, a page that read and wrote its own HTML could double its line breaks, or turn plain text into markup.
- **Objects used as text:** A page can pass an object, such as a `URL`, where the web standard expects text. Before, links and fields got the text `[object Object]`.
- **Clickable tiles around a checkbox:** A tile or row whose script clicks the checkbox inside it runs that script twice for one click, as the web standard says. Before, the script ran again and again until a limit stopped it.
- **F5 key:** F5 and Ctrl+F5 reload the page, as Ctrl+R does. Before, they did nothing.
- **Pages in older text encodings:** Pages in Latin-1, Shift JIS, and the other encodings of the web standard load with the right characters, also inside embedded frames from other sites. Before, one byte outside UTF-8 stopped the whole page.
- **Back and forward buttons:** Back and Forward are gray and do nothing when the tab has no page to go to. The menus, keyboard shortcuts, screen reader actions, and the control list for agents follow the same state.
- **Honest media support answers:** `canPlayType` and `MediaSource.isTypeSupported` report only formats that play, so pages choose a file that works.
- **Password fields in the desktop window:** Password and card fields are visible to the person at the screen. Screenshots and frames for agents still hide them, including inside embedded pages from other sites.

### Security

- **D-Bus dependencies on Linux:** Updated D-Bus dependencies on Linux to address RUSTSEC-2026-0740, RUSTSEC-2026-0741, and RUSTSEC-2026-0752.
- **System messages on Linux:** Another program on the same computer can no longer cut the browser off from desktop services with a malformed message (RUSTSEC-2026-0724). Passwords that are already in the system keyring stay available.

## [0.0.0] (alpha-1) - 2026-12-25

First public alpha release of Browsr, a standalone browser built natively for AI agents and humans sharing one live session.

### Added

- **AI-native browsing over AXP 1.0:** Headless-first browser server exposing 40 capabilities across tabs, navigation, page reading and interaction, downloads, bookmarks, history, permissions, profiles, settings, extensions, developer tools, workspaces, privacy controls, credentials, sync, and recovery.
- **Human and AI in one live session:** Desktop browser window and on-demand visual viewer attached to the same live browser state as AI agents, allowing instant human takeover without reloading or signing in again.
- **Desktop browser interface:** Full multi-tab workspace with vertical or horizontal tabs, address bar, bookmarks, history, downloads, reading list, password manager, 20-section settings, dark and light themes, keyboard navigation, accessibility support, and developer tools with responsive mobile device preview.
- **Security and site isolation:** Multi-process rendering with Linux process sandboxing to isolate each website origin, strict network protections, and redaction of sensitive fields before visual capture.
- **Modern web engine:** Pure-Rust HTML, CSS (flexbox, grid, and media queries), Shadow DOM, and JavaScript engine supporting ES modules, streaming network requests, WebSockets, persistent per-profile storage (cookies, local storage, IndexedDB, and offline cache), Web Workers, rich text editing, and 2D canvas drawing.
- **Typography and international text:** Bundled Orlo Sans and Orlo Mono fonts, webfont loading, variable font support, right-to-left text ordering, complex script shaping (including Arabic and Indic scripts), and automatic system font fallback.
- **Media and real-time communications:** Media element and encrypted media script interfaces, media file metadata, and live WebRTC audio and video sessions. Pages did not show video in this release.
- **Encrypted sync and profiles:** Separate persistent user profiles with optional end-to-end encrypted sync via local storage, WebDAV, self-hosted HTTP, or local network pairing, backed by system keyring storage.
- **Cross-platform packaging and release tooling:** Prebuilt archives, installers, checksums, signed update manifests, and one-line install scripts for Linux, macOS, and Windows.

[Unreleased]: https://github.com/axp-foundation/browsr/compare/v0.0.0-alpha.2...HEAD
[0.0.0-alpha.2]: https://github.com/axp-foundation/browsr/compare/v0.0.0-alpha.1...v0.0.0-alpha.2
[0.0.0]: https://github.com/axp-foundation/browsr/releases/tag/v0.0.0-alpha.1

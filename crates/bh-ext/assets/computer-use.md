# Computer use on Windows

Use this skill whenever the task needs a real desktop application or a screen the file tools cannot see. It records the failure modes that were seen in practice and how to avoid them.

## 1. Look before touching

1. Call `computer_windows` to list titled windows with their bounds. Note which window actually covers the other windows; several windows can share the full screen at once.
2. Take a `screenshot` with `target: "screen"` (the default). Read the returned line: it names the real screen size, the sent image size and the exact x and y scale.
3. If the window is not visible, call `computer_focus` first and take a new screenshot. A successful focus reports that Windows allowed SetForegroundWindow.
4. After every click, key or scroll, take another screenshot. Do not assume an action worked because the call returned.

## 2. Coordinates: image pixels are not screen pixels

The screenshot is fitted to at most 1568 pixels on the long edge. A 1920 wide monitor is therefore sent as about 1568 pixels, a scale of 1.2245. The model sees the small image; the desktop uses full pixels.

- `computer_click` treats `x` and `y` as pixels in the **most recent screenshot** by default and converts them to screen pixels using the scale the screenshot reported.
- Only pass `coordinates: "screen"` when the numbers came from a source that already used real desktop pixels.
- Never mix the two spaces. If a click lands about 18 percent up and left of the target at 1920 wide, the coordinate was not scaled.
- For a region screenshot the mapping also includes the region origin; the tool handles it.
- If the click tool says the pointer stopped somewhere else, no click was sent. Do not retry blindly: focus the window, close remote-control or overlay software, and check again.

## 3. Clicking controls

Prefer the accessibility tree over coordinates when it exists:

1. `computer_read` on the window returns control type, name, automation id and disabled state.
2. `computer_click` with `name` or `automation_id` brings the owning window to the foreground and clicks the control's real clickable point with SendInput.
3. A real click moves the system pointer and verifies it with GetCursorPos before pressing the button. If the pointer cannot move, the tool returns an error instead of a false "clicked".
4. Use `computer_type` for text and `computer_key` for shortcuts. `computer_scroll` scrolls the focused window.

Coordinate clicks are the fallback, not the first choice.

## 4. Chrome, Edge and other Chromium windows

Chromium keeps its page accessibility tree closed until assistive technology is detected. `computer_read` therefore often returns only the frame buttons, and coordinate clicking a web page is fragile.

Use browser tools instead, in this order:

1. A connected browser MCP server, such as `browse`. Its tools start with `mcp__browse__` and work in the user's own browser with their sign-ins.
2. The built-in `browser_session`, `browser_inspect` and `browser_interact` for public pages and for local web apps on localhost.
3. `browser_attach` when the page needs the user's profile and no browser MCP server is connected.

To attach:

1. Start the browser with a debug port, for example
   `chrome.exe --remote-debugging-port=9222`
   or restart the user's browser that way when they agree. Edge accepts the same flag.
2. `browser_attach` with `action: "list"` shows the open pages.
3. Then use `action: "read"`, `"navigate"`, `"click"`, `"fill"` or `"evaluate"` with `match` set to part of the page URL or title. This works with the user's real logins and extensions.
4. The headless `browser_open`, `browser_read`, `browser_click`, `browser_fill` and `browser_evaluate` tools are for public pages that do not need the user's profile.

Do not fight an empty Chromium UI Automation tree with coordinates. Switch to CDP or the browser tools.

## 5. Shell and elevation

`run_shell` normally runs unelevated in a persistent shell. If it replies that sudo is disabled, administrator mode is switched on but no working elevation helper exists. Turn off "Run shell commands as administrator" in Settings or install gsudo; do not retry the same command, and do not treat it as a broken shell.

## 6. Safe order for a desktop task

1. `computer_windows`
2. `computer_focus` on the target
3. `screenshot`
4. `computer_read` for named controls
5. `computer_click` by name, or by image coordinates if no control exists
6. `computer_type` or `computer_key`
7. `screenshot` again to verify
8. Stop and ask before destructive actions, purchases, sending messages, or anything that changes data outside the project.

## 7. Quick diagnosis table

| Symptom | Cause | Fix |
|---|---|---|
| Clicks land up and left, about 18 percent off at 1920 wide | Image pixels passed as screen pixels | Send latest screenshot pixels, or `coordinates: "screen"` for real pixels |
| Click reports success but nothing happens | Click went to another window, or a UIA invoke did nothing | Focus the window, verify the pointer, use SendInput coordinates or the named control |
| Pointer readback does not match the requested point | Another app captures the mouse or the desktop is locked | Stop, unlock or close the blocker, retry |
| `computer_read` on Chrome shows only frame buttons | Chromium accessibility is off | Use `browser_attach` with a debug port or the browser tools |
| `run_shell` says sudo is disabled | Administrator mode without a helper | Turn off administrator mode or install gsudo |

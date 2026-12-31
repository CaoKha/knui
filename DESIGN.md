# Knui design

One window, laid out as the Herdr T4 layout of herdr-app. The work fills it: everything around the panes stays quiet, and only an agent that needs you stands out.

## Layout

- **Top**, 40 high, instead of a title bar. What is free of it moves the window. The window's own buttons are at its end, or at its start on desktops that have them there.
- **Sidebar**, 256 wide, at the left, with a line beside it. Its button at the top hides it, and then stands before the tabs. At the bottom, 40 high, are a gear and a gauge. Spaces and agents share the rest equally. A **+** beside "Spaces" opens a new space at once, at the end or under its repository, with a shell where the program in the focused terminal is now, or else in the folder of the space. It has the name of the repository there, or else of the folder, also if another space has that already.
  - The **gear** opens the **settings**, a dialog as in herdr-app, 800 wide and 600 high, or smaller without that room. Its sections are at the left, 160 wide, and what the shown one has is beside them. A change counts at once and is saved. Escape, a shortcut or a press elsewhere closes the dialog.
    - **Look** has the themes, the dark ones and then the light ones. Each is a small picture of a pane with its colours, 142 wide, with its name below. The one in use has a border in the accent colour. The arrows take the next one or the one before.
  - The **gauge** opens a card over it, 280 wide, with what is left of the plans of Claude Code, Codex and Pi, as in herdr-app. Pi's is OpenCode Go. A limit is its name (Session, Weekly or Monthly), a bar as long as what is left, that in percent, and below it when it starts anew. At 20% left it is yellow, at 10% red. Escape, the gauge, a shortcut or a press elsewhere closes the card.
  - A **space** is 32 high: its first letter in its own colour, its name, and its git branch unless that is main, master or the name itself. The spaces of **worktrees** are under the first one of their repository that is none, 20 further in, with a branch as their icon and a line that comes down from the letter above. The keys for the next space follow this order. An arrow at the end of the upper line folds them, and has the number of those that are out of sight. The one on screen always shows. Without the space of the repository they stay where they are. It has the name of its folder, and follows a shell in it to another one after `cd`, also with its branch and with where new tabs open. In a repository it has the name of that, and a `cd` inside it changes nothing. The last shell that went to another project counts, and an agent still starts again where it was opened. What a script starts gets a tab at the end of the space of its folder, or else a space, and what is on screen stays. A right click offers to close the space, which asks first if that ends a program, also one in the background of a shell. In a repository it also offers to make, open and remove a worktree.
  - A **dialog** asks for these, as in herdr-app. It is a box of the colour of a pane, 440 wide, in the middle of what is before the panel, as a page would cover it: title, what it does, a field or a list, then what the keys do, at the right end, which can be pressed too. Enter agrees. Escape, a shortcut or a press elsewhere takes it away. While git makes or removes a worktree it says so and can be hidden: git goes on. What goes wrong shows in it, and what was typed stays. If it is hidden by then, or if only a hook failed, that shows in a line over the panes until OK. An Enter that is still down from the menu agrees to nothing, and neither does a press in the first half second of a question about a loss.
    - **New worktree** takes a branch, a new one or one that is there or at a remote. The worktree opens as a space.
    - **Open worktree**, 560 wide and 480 high, lists all worktrees of the repository: the main one, then those with the latest commits. A line is 44 high: branch and folder, and at the end "open" if a space has it, or else how old its last commit is. What is typed filters them by both. The arrows choose, and Enter or a press goes to the space or opens one.
    - **Remove worktree** is only for one that is not the main one. It names the folder, the programs that end and all that is only there, files that git ignores too. Programs that the repository itself names, such as filters, don't run for this, so files with such a filter can count as changed. Then the space closes and the folder goes; the branch stays. If there is more to lose by then, nothing goes, and the space comes back with the dialog. A worktree is kept if it is locked, in the middle of a rebase or merge, has something mounted in it, or if another program or space works in it.
  - An **agent** is 36 high: its program's icon, the name of its tab if the user gave it one or else its own, its space, how long it has been in its state, and a mark. The groups are "Needs you", "Done", "Working" and "Idle", in this order. A click folds one, and "Idle" is folded at first. The agent on screen always shows. A right click offers to rename its tab: that shows the agent, with the field in its line.
- A **notification** of the desktop tells when an agent says that it is done, failed or needs an answer while the window is not in front: its name, then what the sidebar says of it and its space. No sound. Each agent has at most one, which goes when the agent works again or the window comes to the front. One that needs an answer also goes when the agent ends. A click brings the window to the front and shows the agent.
- **Tabs**, 24 high, in the top: icon, name and the most urgent mark. Under the pointer the icon becomes a **×** that closes the tab. A middle click closes it too. A right click on a tab of terminals offers to rename it: its name turns into a field, and the tab gets as wide as the new name needs: Enter or a press elsewhere keeps what was typed, Escape doesn't. The name stays after a restart. Without one, the tab is called what is in it. Without room, only its icon is left, and then the tabs scroll. At the end of the bar, before the button of the panel, a **+** with a menu: a terminal, and each coding agent that is installed. It opens in a tab of its own, in the folder of the space.
- A **menu** is 220 wide, its lines 28 high: icon, name and keys. It is a window of its own, as a page would cover it. On a dark theme it is between the colours of a pane and of a chosen line, on a light one as light as a pane. A right click on a space, a tab of terminals or an agent opens one at the pointer, with an icon and a name, and a line before what closes or removes. Only what deletes something is red. A right click in a page does too, with what Chromium offers there: names only, dim if they can't be used now, with lines between groups. The arrows and Enter pick, Escape or a press elsewhere closes it. Of the other keys, only those that it shows work meanwhile.
- **Panes** are cards with corners of 8, split to the right or down, with 8 around and between them. Dragging a gap moves it. No pane gets less than a tenth of its split.
- A terminal has a **head**, 28 high: icon, name and folder. Under the pointer it has buttons to split and close it.
- With more than one pane, the head of those without the keyboard is dimmed.
- **Panel**, 540 wide at first, at the right, with a line beside it. A button at the end of the tabs shows it, and moves into its head then. Dragging the gap before it makes it 360 wide or more, and leaves 360 to the panes. Each space has a panel of its own, and keeps what is open in it. Its tabs look like those of the panes, and the **+** after them offers a web page, changes, pull requests and issues. An empty panel offers the same in its middle. Closing its last tab closes it. A space goes with its last terminal, and its panel with it.
- A **page** is a card in the panel with a **bar**, 36 high: back, forward, reload, address, a sun or a moon, a robot and a shield, then the file it saves last, if any. The sun is there while the page is light, the moon while it is dark. A click switches it at once, for this tab only, and the tab keeps that on other sites too, until it closes or Knui ends. Before the first click a page has the look that Chromium gives it. A site with only one look stays as it is. The shield is there when ads are blocked. A click allows the ads of the site and loads the page again: then it is struck through, and the next click blocks them again. The site keeps this after a restart.
- What a page **asks** (a permission, a dialog) is a line under its bar, one question at a time. It names the site first. Permissions leave the keyboard with the page, so nobody agrees by accident. A server's password goes into Chromium's own dialog, so the app never sees it.
- A coding agent opens **pages of its own**, through `knui-mcp`. They have logins of their own, not the user's. An agent reads a page as an outline, takes a picture of what it shows, clicks what is in it and types in its fields. It does so without the pointer, which stays with the user, and nothing shows it but the page itself. A dialog of the page, such as "Sure?", waits for the user, and the agent hears so. A picture has all that the user would see in the page, also what it embeds from other sites, and none of Knui. A page behind another tab stays there for it, but is told that it shows for that moment. A page of an agent gets a tab in the panel of the space on screen, and shows there unless another page has the keyboard. The keyboard never moves. The first time for each site the page stays empty, with a line under its bar as for what a page asks: "claude-code wants to open example.com.", with "Allow" and "Not now". The line names the agent as it calls itself, and the whole site, over several lines if it is long, with its port if that isn't the usual one. The tab has the yellow "!" meanwhile. "Not now" closes the empty page, and to close it means the same. An answer counts for that agent and site until the agent or Knui ends. If the page is at another site when the agent wants to read it, the line asks whether it may "use" that. A page of agents saves no files, and opens no windows and no dialogs for files. There are ten at most. An agent can close the pages that it opened itself, also one that still asks, which then counts as no answer. It can't close one that has the keyboard.
- The **robot** in the bar of the user's own page lets all agents use it, with the user's logins. It is struck through until then, and on a light ground while they may. The first time after each start, the line under the bar says what it means, with "Allow" and "Not now". It counts for the site that the page is at: when the page goes to another one, the robot is struck through again, and stays so when the page comes back. Another click ends it, and at once what an agent does there. Meanwhile the page saves no files and opens no windows or dialogs for files, also not for the user. A page of agents has no robot, nor has one without a site.
- A window that a page opens, to sign in for example, is a real **window** in the middle of the page, with its site in the title. A link that asks for a page of its own gets a tab after it.
- The panel's **lists** are of the repository that the terminal used last in the shown tab is in, or else of the space's folder.
- **Changes** are the files that are not committed, new ones too, then those in the commits that the default branch doesn't have. A line is 28 high: name, folder, how many lines came and went, and a letter: green A (new), yellow M (changed), red D (deleted), blue R (new name), red "!" (conflict). A click opens the lines of the file below it, and closes them: number, sign and text at 12 in the font of the terminals, green for new ones and red for old ones, with the code in the colours of its language. Long lines go on below. The mouse selects code, over several lines and files, and Ctrl+C copies it without the numbers and signs. A right click then opens a menu: Copy, a line, and "Send to agent" for the agent in the space that says what it does. If there are several, that is a pale line, with the icon and title of each below it, those on screen first. Without one, a pale line says so. The agent gets the whole lines with their file, numbers and signs, and the keyboard, to ask about them: Enter is up to the user. If it ended in the meantime, a line over the panes says so. A line of more than 1000 letters is cut, also in the copy. Any key ends the selection, so the next Ctrl+C is for the terminal again. The list only shows, it changes nothing. It is read every two seconds, but only while it shows and the window is in front.
- **Pulls** and **Issues** come from GitHub. A button at the end of the head reads them again:
  - **Pulls**: those from this branch, also the merged and closed ones, then the others that are open.
  - **Issues**: those assigned to you, then the others that are open.
  - A line has an icon for its state, its title, and under that its number and branches or author. A mark at the end says how the checks went. A click opens the page on GitHub in the panel, or goes to its tab: reading, reviewing and merging happen there.

## Colours

There are 18 themes, 13 dark ones and 5 light ones, with the colours that Herdr gives them (`themes.rs`). Catppuccin Macchiato is the default. A theme colours the window and the terminals. Where small text or a mark is too pale, it gets darker in a light theme and lighter in a dark one, until it has a contrast of 3 on the window, a pane and a chosen line. On a tint, such as that of a new line in a diff, it can have a little less. Terminals keep the colours as they are. A program that chose exact colours of its own keeps those when the theme changes. The window is `chrome`, a pane `surface`, a chosen line `raised` (`look.rs`). Only spaces, a few programs, terminals and these marks have a colour:

| Agent | Mark | Order |
| --- | --- | --- |
| blocked: needs an answer | yellow "!" | 1 |
| error | red "!" | 1 |
| done | green dot | 2 |
| working | blue dashed ring | 3 |
| idle | grey ring | 4 |

| On GitHub | Mark |
| --- | --- |
| open, checks passed | green |
| draft | grey |
| merged | purple |
| closed, checks failed | red |
| checks are running | yellow dashed ring |

Code in a diff has the colours of the theme too (`of_code` in `look.rs`), as Herdr picks them: keywords in its magenta, strings green, numbers and tags red, functions its accent, types yellow, constants and operators cyan, comments grey. The sign and the background say what is new or old, never the colour of the text.

## Type

Inter: names at 14, everything beside them at 12, and what a page or the app says at 13. Terminals use JetBrainsMono Nerd Font at 12, or the system's monospaced font without it. A cell is whole pixels wide and high, and lines and blocks (U+2500 to U+259F) are drawn, not taken from the font, so they meet.

Icons are 12 to 16, of one colour. `icons/LICENSES.md` says where they come from.

## States

- **No spaces:** what a space is, in one line, and a button that opens one in the home folder.
- **Loading:** the pane stays as it was, or empty. No spinner: a terminal opens in 20 ms.
- **Ended or crashed:** what happened, in one line, and one button that starts it again.
- **No changes:** "Nothing changed", or why it isn't known, in one line: no repository, or what `git` says. A file without lines says why: not text, or too much to show.
- **No lists:** why, in one line: no repository, no `gh`, or what `gh` says. Lists of before stay under it. GitHub is asked again every minute, when the branch changes, and by the button, but only while a list shows and the window is in front.
- **No limits:** an agent without a sign-in is not in the card, and without any the card says to sign in. Else a line for each agent says why: the sign-in is too old, it was asked too often, or the service can't be reached. The services are asked when the card opens, each at most once a minute, or later if it says so, and the last limits show until then. After another problem, the next opening asks again. A sign-in is never renewed, as that is up to its agent.
- **Settings that can't be read, or name no theme:** why, in one line over the panes. The last theme stays, or the default one at the start. The settings say it too. If a pick can't be saved, both say why, and the pick stays until Knui ends or the file changes.
- **knui-server can't be reached:** one line over the panes. The panes stay, and it is tried again by itself.

## Keys

They work in a terminal, a page and everywhere else, so they stay clear of what programs use.

| Keys | Do |
| --- | --- |
| Ctrl+Shift+N | new space |
| Ctrl+Shift+T | new tab with a terminal |
| Ctrl+Shift+B | new page in the panel |
| Ctrl+Shift+D, E | terminal to the right, below |
| Ctrl+Shift+J, K | next, previous pane, and the page in the panel |
| Ctrl+PageDown, PageUp | next, previous tab, or page while one has the keyboard |
| Ctrl+Shift+PageDown, PageUp | next, previous space |
| Ctrl+Shift+W | close the pane or page with the keyboard |
| Ctrl+Shift+R | reload the page, or start an ended terminal again |
| Ctrl+Shift+C, V | copy, paste in a terminal |
| Ctrl+Shift+L | address of the page |
| Ctrl+Shift+G | show or hide the panel |

Shift with the mouse selects text and scrolls, also when the program uses the mouse.

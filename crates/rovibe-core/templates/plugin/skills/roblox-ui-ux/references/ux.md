# The use of each screen

## Contents

- Hierarchy
- States and feedback
- HUD
- Shop
- Inventory and grids
- Pop-ups and confirmations
- Notifications
- Settings
- Touch, mouse, gamepad
- Reviewing a screen

## Hierarchy

- In one second the player must see where they are, what they can do, and how to leave. Test: look at the screenshot reduced to a thumbnail.
- One main action per screen, the largest and the only one in the accent colour. Secondary actions are calmer; rare ones are small or in a menu.
- Show what matters now. Ammunition only with a weapon in hand, the build menu only in the build area [R7].
- Group by distance: the space inside a group is at most half of the space between groups.
- Use what players know: a cross at the top right closes, grey means unavailable, a padlock means locked [R7].

## States and feedback

- Each button: normal, hover (mouse), pressed, disabled, focused (gamepad). The press answers in the same frame, before the server does.
- While the server answers, the button is busy and cannot be pressed twice. If the server refuses, the interface goes back and says why.
- Disabled always says what is missing: "Level 10", "40 more coins".
- Important results get two signals (movement and sound, colour and icon). Ordinary ones get one.
- Durations: 0.1 s for a press, 0.15 to 0.25 s for a panel. Closing is faster than opening. An animation never blocks input.
- Loading and empty are screens too: "No pets yet. Hatch your first egg." with the button that leads there.

## HUD

- Start from zero and add only what a decision depends on. Four groups at most.
- The centre and the lower middle belong to the game. Permanent information goes to the edges, always at the same place.
- A value that changes moves briefly (the coin counter grows), so that the player learns where it is.
- During the first minutes, elements appear when they become useful: see the `roblox-retention` skill.
- Pictures before words: an icon and a number need no translation.

## Shop

- The item is the picture, large. Then name, effect in one line, price. Nothing else on the card.
- The price is on the button. The player's money is visible on the same screen.
- Too expensive: the button stays readable and says how much is missing. For Robux, show Roblox's own purchase window and add no countdown or false discount.
- Two or three categories as tabs; more than one screen of scrolling needs a better sort.
- After the purchase: the item, where it went, and "Equip".

## Inventory and grids

- Square cells of a fixed size, the image filling most of the cell, the quantity in a corner.
- What is equipped comes first and shows it with its fill and a check mark.
- Selecting shows the details beside the grid (computer) or in the lower part (phone), without covering the selected item.
- Rarity: the cell's background and the name of the rarity in the details, not a coloured outline.
- Above about 100 cells, create only the visible ones and reuse them.

## Pop-ups and confirmations

- A pop-up interrupts: only for a decision that cannot wait. Never two at once, never on arrival, never during a fight.
- Ask for confirmation only for what cannot be undone or costs Robux or a rare item. The buttons say the action: "Sell the dragon" and "Keep it".
- Closing works in every usual way: the cross, a tap outside, B on a gamepad.

## Notifications

- One place, one list, three visible at most, the same events grouped ("+3 wood").
- Four to six seconds, longer if the text is long. What must not be missed is not a notification.

## Settings

- Music and effects volume at least, then what the game needs (camera, quality). Changes apply at once and are saved.

## Touch, mouse, gamepad

- `UserInputService.PreferredInput` says what the player uses now, and changes during the game: listen to it and change the hints (key, button, finger). Do not
  guess the device from the screen's size.
- Touch: 74 design pixels at least per button (44 px on a phone), 12 between two buttons, nothing that exists only on hover.
- Gamepad: open a menu with `GuiService:Select(menu)`, move with the stick through everything, close with B, give the focus back to where it was.
  `SelectionGroup` keeps the focus inside an open menu.
- Text entry covers half of a phone's screen with the keyboard: the text box goes in the upper half.

## Reviewing a screen

1. `studio_ui_check` on a phone, a computer and a TV ([scaling.md](scaling.md#test-on-real-screen-sizes)), then the screenshots.
2. Try to do the screen's main action as a new player: count the taps, note each hesitation.
3. Go through the reflexes of [style.md](style.md#what-looks-machine-made-and-what-to-do-instead).
4. Report the three most serious problems first, each with its place, its effect on the player and its repair. Taste comes after what blocks.

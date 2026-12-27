# Finding a style, and not looking machine-made

## Contents

- Where the style comes from
- Asking the user
- From the theme to the interface
- Starting points by theme
- The theme module
- What looks machine-made, and what to do instead
- Writing in the interface

## Where the style comes from

Stop at the first one that answers:

1. The mission, or what the user said in the conversation.
2. The game's context documents (the GDD has a question about the interface's style) and the memory note "UI style".
3. The game's existing screens, when the user has not asked to change them.
4. The user: ask.
5. The game's theme, when the user has no precise idea or says to decide.

## Asking the user

One message, in the user's language, that can be answered in one word. Look at the game first (`studio_views`, the GDD), then offer two or
three directions **made for this game**, one recommended, and leave the door open:

> Quel style veux-tu pour l'interface de la boutique ? Pour un jeu de pirates, je vois :
> 1. Cabine du capitaine : bois sombre, parchemin, étiquettes de cuir. C'est celui que je conseille.
> 2. Carte au trésor : papier usé, encre, tampons rouges.
> 3. Jouet : formes rondes et épaisses, couleurs vives, comme un bateau en plastique.
>
> Tu peux aussi me donner un jeu ou une image dont tu aimes l'interface. Si tu n'as pas d'idée, je pars sur le 1.

"Modern", "clean" and "simple" are not directions: they say nothing about this game. If a direction is hard to picture, show one screen in two styles
rather than describing it more. Set `agent_status` to waiting with the question, and go on with the grey layout meanwhile.

## From the theme to the interface

Answer these five questions in writing before opening Studio:

1. **What is this game about, in one sentence, and what should the player feel?** Hurry, cosiness, fear, pride, silliness.
2. **Which object of this world would carry this information?** A price is a tag on a string, a quest is a poster on a wall, health is a gauge on a
   dashboard. That object gives the material, the shape and the way it opens. Pick one or two objects for the whole game, not one per screen.
3. **Which shape comes back?** One silhouette taken from the world, repeated everywhere: a cut corner, a wavy edge, a slanted plate. A sports game
   can lean everything into parallelograms; that alone made one game's interface recognisable [G2].
4. **Which colours are in the world already?** Take them from the map with `studio_views`: one dominant, one neutral, one accent kept for the main action. The
   accent must stand out from the 3D world as well as from the panel.
5. **Which voice?** The title font may have character. Body text and numbers stay plain and readable.

Then test the idea on **three pieces only**, the HUD, one large panel and one small alert, before the rest [G1]. If they do not look like the same
family, the idea is not clear yet.

The theme never costs legibility: a parchment is a calm surface with a texture at its edges, not a photo of paper under the text.

## Starting points by theme

To get past the blank page, not to copy. The first idea for a theme is everyone's idea: keep what is true in this game and change the rest. Every font
here is built into Roblox (`Font.fromEnum(Enum.Font.…)`).

| Theme | Object and material | Shape and movement | Title font, body font | The trap |
|---|---|---|---|---|
| Cartoon simulator, tycoon | moulded toys, stickers, shop signs | thick, rounded, slightly tilted; quick pops | FredokaOne or LuckiestGuy, Nunito | everything saturated: keep one calm surface |
| Horror | what the character holds: a torch, a notebook, a camera | almost nothing on screen; slow fades | SpecialElite, Merriweather | dripping letters and blood red everywhere |
| Medieval, fantasy | wood, leather, wax seal, engraved metal | symmetrical, heavy; unrolls, stamps | GrenzeGotisch or Fondamento, Merriweather | gothic letters in body text |
| Science fiction | the ship's instruments, printed labels, one type of screen | cut corners, a strict grid; dry and fast | Michroma or Sarpanch, TitilliumWeb | cyan neon on black |
| Racing, sport | scoreboard, number plate, race suit | slanted, wide; slides sideways | Oswald, RobotoCondensed | speed lines behind text |
| Survival, nature | canvas, cardboard, rope, field notebook | irregular edges, hand-placed | PermanentMarker, PatrickHand | khaki on brown: too little contrast |
| Restaurant, cosy life | menu, order slip, chalkboard, tile | soft, generous margins; gentle slides | AmaticSC or Kalam, Nunito | cream and serif as a reflex |
| Retro, arcade | cartridge, arcade cabinet, pixels | square, by steps; no smooth easing | Arcade, RobotoMono | pixel font under 21 design px |
| City, role play | phone, ticket, bank card, road sign | the object's real proportions | BuilderSans in two weights | a copy of a real brand |

## The theme module

One ModuleScript in the client code holds the decisions, and every screen reads it:

```lua
local Theme = {
	colors = {
		surface = Color3.fromRGB(94, 62, 40), -- wood
		raised = Color3.fromRGB(233, 214, 176), -- parchment, on the wood
		ink = Color3.fromRGB(48, 30, 20), -- text on parchment
		accent = Color3.fromRGB(196, 58, 40), -- the main action only
		disabled = Color3.fromRGB(150, 134, 112),
	},
	text = { caption = 21, body = 24, button = 28, heading = 36, title = 52 },
	fonts = {
		title = Font.fromEnum(Enum.Font.Fondamento),
		body = Font.fromEnum(Enum.Font.Merriweather),
	},
	gap = { tight = 8, normal = 16, wide = 32 },
	layer = { hud = 0, menu = 10, popup = 20, notice = 30 },
}
return Theme
```

- A colour has one job. If red is the main action, an error is not only red.
- Contrast between text and its background: 4.5:1 at least, 3:1 for large text [X2]. Compute it, don't guess.
- Never colour alone: a rarity has a name or a shape, a refusal has an icon or a word.

## What looks machine-made, and what to do instead

The first three are the user's own rules [user, 2026-12-27]. The others come back from one article to the next [A1, A2, A3, A4].
One of them can be a choice. If you cannot say why it is there **in this game**, it is a reflex: replace it.

| Reflex | Instead |
|---|---|
| **A dark or coloured box with a white, black or coloured outline** (`UIStroke` or `BorderSizePixel` on a panel, a card, a button) | A surface clearly lighter or darker than what is behind; a soft `UIShadow`; the edge of a material (`ScaleType.Slice` image); or no box at all, only space |
| **A coloured bar on the left** of a card, a row, a notification | An icon, a tinted background for the whole row, the position in the list, a tag that hangs |
| **Information separated by dots** `·` `•` `|` | Separate elements in a row with a gap, two lines, or a sentence |
| Purple-to-blue gradient, neon on black, glow around everything | The colours of the game's world, flat; light only where something in the world would give light |
| Gradient inside the letters | One colour; weight and size give the emphasis |
| The same rounded rectangle for everything | The game's own silhouette; different shapes for different jobs |
| Cards inside cards, a box around each piece of information | One surface, then space and text sizes to group |
| Three or six identical cards with icon, title, sentence | Sizes that follow importance: the featured offer is large, the others are a list |
| Emoji as icons, sparkles and stars as decoration | One icon family, drawn for the game, same angle and same thickness |
| Coloured status dots that mean nothing | Remove them, or a word |
| Little uppercase labels above every title, badges "NEW" everywhere | The title alone; one badge per screen at most |
| Everything centred | Text aligned on one edge; centre only a title or a single message |
| Everything animated, everything bouncing | Movement when something happened. Respect `GuiService.ReducedMotionEnabled` |
| Pure black, pure white, generic grey | Neutrals tinted by the game's dominant colour |
| Frosted glass panels | An opaque material of the game |

**Selected, focused, equipped** are states, not decoration, and still do not need an outline: change the fill, lift or enlarge the
element, add a check mark. For a gamepad, keep Roblox's selection frame, or give it the game's shape through `SelectionImageObject`: a player without a mouse
must see where they are.

When the user explicitly wants an outlined style (comic book, stickers), do it well: the same outline on everything, characters and icons included, because
it is then the material of the game.

## Writing in the interface

- Buttons are verbs about the result: "Buy", "Equip", "Join the race". Not "OK", "Submit", "Confirm action".
- One idea per message, with the words a ten-year-old uses. "You need 40 more coins", not "Insufficient funds".
- No dot separators, long dashes, arrows between words, colons after every label, or exclamation marks on every line.
- No slogans: "Unleash your potential", "Elevate your experience". Say what the thing does.
- Sentence case. Capitals only for one or two words, if it is the game's voice.
- No invented numbers, reviews or player counts.

| Before | After |
|---|---|
| `⚔️ Iron Sword · Rare · Lvl 5+` | "Iron sword" as the heading, a "Rare" tag next to it, "From level 5" as the caption below |
| `SUCCESS! • Purchase completed — Enjoy!` | "The iron sword is yours" |
| `Daily Reward | Day 3 | 500 Coins` | "Day 3" as the heading, a coin icon with "500" |

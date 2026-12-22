# The shop: passes, products, badges

What is bought, and what it gives, is written in the game's code. An item made here gives **nothing** until the code
handles its id. So the order is always: code ready and tested, item created **not for sale**, id put in the code, the
user publishes, then the item goes on sale.

## Game passes and developer products

- A pass is bought once and kept; a product can be bought again and again.
- Create: `GamePasses_CreateGamePass`, `DeveloperProducts_CreateDeveloperProductV2` (name, description, `imageFile` in `files`,
  `isForSale: false` first). Note the id of the answer.
- Change: `cloud_api_find query: "update game pass"`. Send only the fields that change.
- **Prices belong to the user.** Give a price only when they said it, and write old price → new price in your message
  before calling. Never put an item on sale on your own.
- Look at the shop of `cloud_overview` first: a pass that is not for sale may be there on purpose.

## Badges

- Creating one is free a few times a day per game; after that Roblox asks for Robux and RoVibe refuses (the expected
  cost must be 0: wait for the next day).
- The link RoVibe opens for the key does not ask for the permission to create badges, because it can also spend Robux.
  If the user wants you to create them, they add `legacy-universe.badge` (manage and spend Robux) to the key.
- Changing the name, description and icon of a badge works without it.
- Good badges: one in the first minutes (welcome), a few for real goals, one that is hard. A badge nobody has earned
  after a week (`awarded` in `cloud_overview`) is broken or too hidden: check the code.

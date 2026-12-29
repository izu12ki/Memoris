# Memoris sync server

This is the server that [Memoris](https://github.com/izu12ki/Memoris), a Markdown notepad, uses to sync notes between computers. It runs in your own Cloudflare account: a Worker that accepts requests only with your key, a Durable Object that stores the notes, and an R2 bucket that stores the pictures.

## Set it up

You need a Cloudflare account and a GitHub or GitLab account. In Memoris, open Settings → **Sync**:

1. Press **Open R2** and sign up for R2 first. It is free up to 10 GB, but Cloudflare asks for a payment method.
2. Press **Start syncing**. Memoris copies a new key and opens the Deploy to Cloudflare page, which copies this code into your account and deploys it. Paste the key into `MEMORIS_KEY`, and keep **Protect with Cloudflare Access** off.
3. Find the Worker's address (`https://…workers.dev`): open **Workers & Pages** in the Cloudflare dashboard and select the Worker. Paste the address into Memoris and press **Connect**.

For another computer, use **Copy connection code** and **Paste connection code**.

`MEMORIS_KEY` must be at least 32 characters; Memoris makes a 64-character one. Anyone who has it can read and change your notes. Notes travel over HTTPS but are not encrypted inside your Cloudflare account.

**A deployed Worker does not update itself.** Updating Memoris, or a change in the Memoris repository, does not change the copy in your account.

## Limits

| | Limit | Set by |
|---|---|---|
| One note | 4 MB | Memoris |
| One picture | 25 MB | Memoris |
| All notes together | 0.95 GB | Memoris, to stop before the 1 GB of Cloudflare's free plan |
| All pictures together | 9.5 GB | Memoris, to stop before R2's free 10 GB |
| Deleted notes and pictures | kept 30 days | Memoris |

The Worker decides only which names it accepts, how large a file may be and how much fits in all. Which files are synced is up to the app: the Worker takes any kind of file, keeps `.md` files in the Durable Object and puts everything else in R2, where it counts as a picture. It also keeps the time each file was last changed, as the app reports it.

The Worker refuses a file over its limit, and anything that needs more space once a total is reached. Deleting still works, and the space comes back 30 days later. The total for notes is the size of the Durable Object's database, so it includes deleted notes that are still kept. It stops early because at 1 GB Cloudflare refuses new and changed rows, and a deletion writes some too. Cloudflare's free amounts are for your whole account, and R2 use beyond them is billed.

## Get a deleted file back

The computers that sync keep what was deleted elsewhere in their `removed` folder (**Open deleted notes folder** in Memoris). The Worker keeps deleted files for 30 days as well. There is no screen for them yet, so ask the Worker directly. To get your key, press **Reconnect** and then **Copy key** in Memoris.

These commands are for a Unix shell (bash or zsh). They keep the key out of your shell history and the process list. First run this line on its own, paste the key and press Enter (nothing is shown):

```bash
read -rs KEY
```

Then, with your Worker's address:

```bash
URL=https://your-worker.workers.dev
auth() { printf 'header = "Authorization: Bearer %s"\n' "$KEY"; }
```

List the deleted files with their id and path. If `more` is true, add `?after=<next>` for the rest:

```bash
auth | curl --config - "$URL/v1/deleted"
```

When Memoris renames a note to match its title, the old name is listed here too. It holds the line `Memoris moved this note: …` with the new name in lower case, and the text is in the note under that name. If the old name ends in a number, as in `Untitled 1.md`, a second line holds a checksum of the text it replaced. Names made of a date and time, such as `2026-12-29 192344.md`, have no second line.

Save one of them, by id:

```bash
auth | curl --config - --fail "$URL/v1/deleted/1" -o restored.md
```

Put the saved file into your notes folder and it syncs again. For a picture, give it the same extension it had.

## Run it on your computer

Nothing here touches your Cloudflare account.

```bash
npm ci
echo "MEMORIS_KEY=a-local-key-of-32-characters-or-more" > .dev.vars
npx wrangler dev
```

The server listens on `http://localhost:8787`. Tests and type check:

```bash
npx vitest run
npx tsc --noEmit
```

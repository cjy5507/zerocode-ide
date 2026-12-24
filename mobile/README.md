# ZeroIDE Mobile

On iOS and Android, pick an AI account on the first screen to use an
assistant on the phone, or scan the QR code to continue work on a PC.
The app keeps credentials in the phone’s Keychain or Keystore. The bundled
page (`ui/phone`) receives neither the credentials nor direct network access.

Open **Settings** from the welcome screen or the bottom tab. You can review
AI accounts and the PC connection before signing in. To allow phone tools,
choose an assistant, then use **Phone access**. Opening settings does not
grant access. A PC connection adds **Work**; it is not required for chat.

Tap a tab or swipe across the middle of a top-level screen. Swipe left for
the next tab and right for the previous one. The tabs stop at either end.
When entering text, selecting a message or using a sheet, use its controls
instead. Switching tabs keeps the draft and reading position and stops
live voice capture. Swipe back before letting go to stay where you are.
Tap outside an unedited sheet to close it. Reduce Motion keeps the gestures
and skips the sliding animation. Beside a PC, **Work** and **Settings** show
which PC is connected at the top; a conversation gets that room.

## Pair and review work

1. Click the QR icon in the PC sidebar, enable the mobile app link and scan
   the code with **Scan QR code**. Reopening the PC view keeps a valid code.
   Approve only if both screens show the same digits. Pairing starts read-only.
2. On the PC, open **Settings › Permissions › Phones**. Check the registration
   time and last four characters of the device ID, especially for two phones
   with the same name. Turn on **Full mobile access** and confirm the scope
   once. Only do this for a phone you trust.
3. In **Work**, tap a project to expand it, then a task to see its conversation,
   tools and changes. The agent name opens the full title and related tasks.
   A session without a readable structured log still shows its status.
   A running agent that supports steering can receive follow-ups immediately.
   When a busy conversation cannot accept a follow-up, tap **Send when done**
   to send it once after the task finishes. Keep the conversation open.
   Editing, leaving, a new approval or a changed grant cancels the queue.
   A draft alone never schedules delivery. Selecting a different
   device is explicit. Stopping Computer Use leaves the agents running.

Use the computer name at the top to switch PCs or scan another QR code.
The app remembers each PC separately. Only the selected PC receives requests.
After switching, check its name and route before approving work. Identical
names have a short identifier. The QR match number still requires independent
confirmation. A reconnect never selects a different PC. Losing or forgetting
one pairing keeps the others, and the phone asks which one to open next.

Projects start collapsed. The count and status show where attention is
needed. Search opens matches across the selected PC. Clearing search restores
your open projects. The new task button sits beside search. A phone draft
remains local while checking the same conversation. Switching computers closes
the page, so the app asks first when it detects unsent input. A PC restart
can require a fresh access grant even when the pairing is still saved.

The PC grant covers work history, answers, individual bot approvals,
instructions, stopping Computer Use, new tasks and available IDE assistants. History may contain
private project information. Agent activity may incur charges. Pairing alone
never grants control of a phone. The phone never receives a terminal screen.

Uncheck to withdraw the session grant and any added folders. Turning off the
link or quitting the PC app also ends the grant. A previously authorized
device may show **Previous permissions only** until you remove the old
permissions or explicitly replace them. A waiting device sees no work
details. Reapproval always returns it to read-only access.

### Start a task on the PC

1. With full access on, choose an open project. To include another location,
   click **Allow parent folder** on the PC and use the system folder dialog.
2. Tap **New task** on the phone. Choose an open IDE project or an allowed
   parent and browse its subfolders. **Create on PC and select** creates one
   real directory immediately. Canceling the task leaves that directory in
   place. Existing entries are never overwritten. Links and hidden folders
   are skipped.
3. Choose an installed agent, optionally select a model from the PC's list,
   enter the task and tap **Start task**. The IDE opens a background tab.
   Agent permissions and usage charges follow the PC's configuration.
   The folder selection limits browsing, creation and the starting directory.
   It does not sandbox an agent's later actions.

Use **Revoke added folders** to remove the extra locations.
The phone cannot supply an absolute
path or reopen a location with an expired grant. If the connection drops
during creation, check the folder or the list of tasks before trying again.

The page bundles the agent and model marks from `ui/marks`. The installed app
keeps its work and assistant tabs when paired with an earlier PC. Update and
reopen the PC app to use new capabilities with that pairing.

### Optional local Orca sessions

In Orca, load the [orca](orca/) folder as a trusted worker plugin on the
same computer (host API 1.10 or later). Review the two read capabilities,
then run **ZeroIDE Mobile: Share local sessions** in Orca. The phone's
source selector appears when more than one IDE has work to show.

The worker writes the local workspace name, task title, agent, state,
timestamp and provider session ID to a private, short-lived local file.
The PC reads a conversation only if its local reader can identify the
session in the matching agent store. Remote hosts, closed sessions and
terminal input are outside this connection. **ZeroIDE Mobile: Stop
sharing** removes the file. If Orca exits unexpectedly, the PC ignores
the file after two missed updates.

## Personal assistant

### Start a chat

- On the welcome screen, choose a provider. A successful sign-in opens
  the conversation. A saved account opens in one tap. **⋯ › Back to
  start** leaves the credentials on this phone.
- With no paired PC the app opens on your last conversation. **⋯ › Back to
  start** leads to the other accounts and to pairing.
- Opening the app or an account again goes on with the conversation you
  left there. Each account keeps its own, so changing the AI hands nothing
  over. Another account or server address starts a new conversation. So does
  another key, unless the chat is open when you change it. The phone keeps
  the newest 200 messages of a conversation. The model receives the recent
  ones and a summary of the rest.
- **Chat history** is the first button at the top of the chat. Each row
  shows what the chat began with, what you asked last and when. A chat with
  another account names its AI and goes on with it. Once that account is
  signed out, or its key was changed, the row names no AI: you can read the
  chat, and your next question in it goes to the account in use. **Delete all
  chats** under the rows says how many go and asks first: it cannot be undone.
  What the assistant remembers stays.
- A question that got no answer, or only part of one, stays in the chat with
  **Send again** under it, also after you close the app. The app never sends
  it by itself. What the assistant already did for that question, such as
  reading your calendar, is not done twice while you stay in that chat. A
  team question starts over. **Send again** is gone for a question with a
  photo once you leave the chat, and in a chat whose account is gone.
- On iPhone, pressing a notification the assistant set for you opens the chat
  it was set in, at the question that asked for it, also when the app was
  closed. Nothing is sent. If that chat is no longer kept, your current chat
  opens and says so. A notification set by an earlier version opens the end
  of your current chat.
- You can lock the phone or open another app while an answer is on its way:
  iOS then lets the app go on for a short time. A question whose answer does
  not end in it is there to send again.
- **On this phone:** sign in or add an API key. These accounts work even
  when the paired PC is offline, and the app does not wait for that PC to
  open them. Use **Work** to control PC tasks. Beside a paired PC the app
  opens where you were last, on **Work** or on the assistant.
- An account whose login or key was refused says so in the account list until
  you close the app, and opens at the ways to sign in. **Reconnect** in an
  account does the same at any time. Signing in to the same account again
  keeps its chats, its model and its team; another person's login starts a
  new chat, also for a colleague in your ChatGPT workspace, and the app shares
  neither memories nor soul again until you say yes. An API key or an
  OpenRouter sign-in says nothing of whose it is: a new one keeps the model,
  and clears the account's nickname, its links and every team it is in. The
  open chat goes on with your next question. If you leave it or close the app
  before that, it waits in **Chat history**.
- **On the paired PC:** after QR pairing and approval on the PC, open the
  account picker in **Assistant**. The IDE's available agents appear beside
  phone accounts. Select one to send a new request through that PC. The
  agent uses the login on the PC and may still need you to sign in there.
  Pairing alone selects no agent on the PC and sends it nothing. The phone
  account you used last stays open beside it.
  If the PC goes offline, messages are not rerouted to a phone account.
- Tap the line under the assistant's name to change the provider or its
  available settings. Use **Chat history** for saved
  phone conversations. Provider quotas and retention policies apply.

Sign-in and phone access are separate. Forgetting a PC does not sign the
phone out. The app never imports the PC's rotating tokens.

### Address an AI for one message

In a phone chat, type **@** on the first line or choose **+ → Mention an AI**.
Pick a connected account or type its name or nickname, then tap **Send**.
For example, `@Codex` selects your connected OpenAI account. Check the names
above the draft. A tap on a selected name removes it.

You can also call someone by name, for example “Gemini, what do you think?”
or “제미니야, 네 생각은 어때?”. The reply comes from the AI you addressed.
Tap × to keep your wording and use the usual room instead. During a live
voice conversation, calling someone outside the selected team leaves a draft
for you to review before sending.

One name asks only that AI. With several names, the first leads the group
and the others participate. A photo goes to one named account. The next
untagged message uses the original account and saved team. IDE accounts
are separate. A guest receives the question without access to the chat
owner's private memory, tools or history. A consecutive follow-up to the
same guest can refer to the last exchange.

- **Gemini:** Google sign-in needs a registered client for this app. A Google
  account alone does not grant a project access to the Gemini API. If the
  phone says Google sign-in is not enabled in this version, changing phone
  permissions will not help. The publisher must configure the signed build.
  With the app's Google login, phone reads appear in a temporary panel. Dismiss
  it or send the next message to clear it. Gemini receives the action status.
  The web pages and places it looks up are public and do reach Gemini.
  Your messages, explicit attachments and choices still go to Gemini. Saved
  notes and reopened history stay local. For calls, pick a contact and check
  the number on the confirmation card. Automatic photo sharing, custom MCP
  schemas and screen inspection are unavailable with this login.
  Follow the [Gemini API terms](https://ai.google.dev/gemini-api/terms).
  Use this integration for adult professional or development work. Free-tier
  messages and attachments can be reviewed. Keep personal, confidential
  and sensitive information out of requests.
- **Codex:** the ChatGPT browser and device-code options require explicit
  opt-in. Both use the ChatGPT session, not a second API key exchange.
  Only enter a device code you requested yourself, on the OpenAI page.
  Tap the line under the assistant's name to see the account's choices.
  ChatGPT uses the Codex catalog. An OpenAI API key uses the OpenAI API
  catalog instead. Selecting a model does not send a chat message.
- **Claude:** use an Anthropic API key on the phone. [Signing in with
  Claude](https://platform.claude.com/docs/en/manage-claude/oauth-apps/sign-in-with-claude)
  identifies a person, but does not authorize model calls. A [Claude Code
  subscription](https://code.claude.com/docs/en/legal-and-compliance) does
  not pay for calls made by this app. Use **Work** for a PC session.
- **OpenRouter:** [browser sign-in](https://openrouter.ai/docs/use-cases/oauth-pkce)
  is available only from the separate **OpenRouter** entry. Its account
  and credits are independent of Claude and Google. Neither the Claude nor
  the Gemini sign-in screen switches you to OpenRouter.

### Connect your own model server

In **Settings**, open AI connections and expand **More connections**. Choose
**Home server** for a self-hosted OpenAI-compatible AI service, **Ollama**
for Ollama, or the custom option for another compatible endpoint. Each
connection keeps its own address, model and credential on this phone.

For a home server, first join its Wi-Fi or trusted VPN. Enter its address
**as seen from the phone**. `localhost` means the phone, not the host running
the model. Pairing the PC in Work does not forward traffic to your server.
This connects an AI service, not a desktop session or a file share.

Use an HTTPS API base such as `https://models.example.com/v1`, not the full
chat endpoint. Check the connection and pick a model, or enter its exact ID
if the server does not publish a list. Use a key issued for that server only.
[Ollama's compatibility API](https://docs.ollama.com/api/openai-compatibility)
uses port `11434` by default. Do not expose an unauthenticated server to the
internet. Only use keyless HTTP with a literal local IP on a trusted network:
it leaves messages and tool results unencrypted in transit. Use HTTPS for
private data. Whether a model can use tools or images depends on the model
and server.

### Name teammates and choose how they collaborate

Tap the assistant's face above a phone conversation to open its home.
The bookshelf opens memory and naming settings. The desk shows the latest
answer, and the table shows the team's exchanges. Use **Replay today** to
review today's messages in this conversation. Use **⋯ › Bot style & names**
to choose a colour and a head for each AI and to set nicknames, or clear a
nickname to use the provider name. A look stays when its account is signed out.
Tap a connection to choose how the pair works together.
Larger teams show the selected member's connections in a list.

The phone stores names and pair preferences with its other assistant
settings. Each AI receives its own nickname. When you send a team
question, the lead sees your selection and workers see the assigned
members and their own relationships. Keep personal information out of
nicknames. Renaming someone keeps their relationships. Disconnecting an
account, or putting another account or key in its place, clears its name
and links. An edit takes effect on the next question.

Tap the faces above the chat to choose a team, and later to turn it on or
off. **⋯ › Edit team** changes who is in it. In Debate,
a teammate can respond to another member's findings. A configured partner
with a completed report takes priority. Choosing a relationship neither
starts a conversation nor changes participants, tool permissions or the
number of review rounds.

### Try a different option in an answer

When a model returns a comparison card, tap a choice to update the preview
and see how the value compares with the limit. The same choice appears in
chat and in the latest answer at the desk. The phone uses built-in
illustrations or a proportional chart. The model supplies the values and
descriptions. Check measurements and assumptions before relying on them.

Changing a choice sends no request. A removable quote above the composer
shows what will accompany your next typed question. Tap the cross to
remove it. Starting a new conversation clears the selection.

### Memories and personality

After an answer the phone asks once whether to remember you. Tap
**Remember me** to carry three things over to every new chat: your
memories, your personality text, and where your last five chats with that
account began and ended. This works with phone access off. **Not now**
changes nothing.

From then on the phone notes lasting things you tell it by itself, such as
a name, an allergy or how you like to be helped. A line under the chat
shows what it noted. **Undo** takes that back until your next question.
Say "remember this" and it looks at once. Otherwise it waits until the chat
has been quiet for 45 seconds, or until you open **Memories**. Until then a
new chat is told your latest words as you wrote them.

- **What it sends:** one short request without tools, to the account you
  were talking to. It holds only your own messages since the last time, up
  to 30, and the memories that go along with a question anyway. Your next
  question cancels it. The account counts it like any other request.
- **What it keeps:** at most five notes a time, up to 200 characters each.
  Every note has to rest on words you wrote. The phone itself refuses
  passwords, codes and long numbers. It changes or drops a note you wrote or
  edited only when you ask it to.
- **What it leaves alone:** chats from before you said yes, except the last
  day's, chats from while it was off, and messages with text from a file,
  web page, app or mail in them.

Open **⋯ › Memories** to add, edit or delete a memory. Turn off **Learn
from chats** to stop the notes, or **Remember me** to keep all memories on
the phone. **Soul** holds what you want the assistant to be like, up to
1,500 characters. It goes to the AI you use once you save it, and has its
own switch. At most 3,000 characters of memories go along, those you wrote
first and then the newest. The screen says how many that is.

Memories and personality are yours, not one account's: they go to
whichever phone account you use. No chat is told to another account.
Google sign-in, guests, teammates and PC agents receive none of this. The
page shows what the phone just noted and how many memories there are, never
the list.

### Learning from corrections

When phone access and **Learn from chats** are on, ask for a lasting
preference, such as shorter replies. The assistant shows the settings it
changed. Tap **Undo** before your next request to revert that change.
Other preferences and your memories stay in place. The phone uses the
commands you typed in the current conversation to sort the suggestions
shown when you type \`/\`. It keeps no separate usage log.

To change how a saved skill works, describe the correction. When the
assistant proposes replacing that skill, review the new steps and approve
or cancel. After a change the assistant can use the new instructions in
the same chat. The review itself needs no separate background model call.

### Voice and phone actions

The microphone dictates editable words. Review them and press **Send**.
The answer comes in writing, and the phone reads its first paragraph aloud.
Tap **Read aloud** under an answer to hear all of it.

The waveform starts **Live voice**, which sends a completed utterance,
reads the reply in pieces and listens again. Stop, typing, an approval
request or leaving the conversation interrupts the loop. Interim captions
stay in the app and are discarded after the turn. OS speech services may
use the network. Neither raw audio nor the address book enters the page.

On a phone account, tap the calendar, text or directions suggestion to
prepare a request. Edit and send it when ready. The assistant can open a
draft or request an action through the phone’s tool catalog. The confirmation
card identifies the action and target. **Open draft** leaves final delivery
to the system app. Cancel discards the request. A photo or a location
you attach manually stays in the draft until sent.

New teams start in **Auto**. The lead can answer from the conversation
or ask only the selected teammates needed for a question. The saved roster
stays the same. Choose **Everyone** to give each member a task, or **Discuss**
to add one peer review per responding teammate when at least two respond.
Existing teams keep their previous settings. Tap the team icon to turn it
off or back on, or the arrow to edit it. A finished exchange folds under
its heading unless you are reading it. Open the heading to check assignments,
responses and sources. A partial result stays open.

In a team, only the lead can request enabled phone tools. Personal actions
use the usual confirmation cards and stay with the lead. For nearby
research, the phone uses the system location and geocoding services to
show an area name first. Approving shares that name with the selected team
and, if enabled, the search service. No coordinates or street address are
attached by this flow. Cancel to stop the request without sharing the area.

**Phone access** is off until you allow the assistant to use tools on this
phone. Expand the list to review the supported actions. Neither signing in
nor granting full access on a PC turns this on. Turn it off to stop new tool
calls and cancel pending confirmations. Chat and manual attachments remain
available. The OS still controls access to the microphone, camera, calendar,
location and other protected resources when you use those features. The
app does not request all OS permissions at sign-in.

With access on, ask the assistant to check storage, or choose **Settings →
Phone access → Check storage** to read it without asking a model. The phone
shows free and total space and, when measurable, the size of ZeroIDE's own
cache. A cache is not necessarily junk. Neither action inspects other apps'
files or deletes anything. The figures are displayed locally, not included
in model requests, read-aloud text or saved conversations. The model gets
only the result of the action, not the measurements.

### Web search

With **Phone access** on, the assistant can search the web and read public
pages, with any sign-in and no API key. The phone sends the search terms to
[Exa](https://exa.ai/privacy-policy), or to
[Parallel](https://parallel.ai/privacy-policy) when Exa is busy or out of
reach. Both may use the terms to improve their services. The assistant is
told to leave names, contacts and plans out of a search. The phone reads the
pages itself. Exa reads a page that a search found and the phone cannot, such
as a PDF or one that a script writes: it gets the address of that page. If
neither service answers, the assistant says that the search did not work. It
doesn't report that as "no results".

### Places on a map

On an iPhone with iOS 18 or later and **Phone access** on, the assistant can
look for places with Apple Maps. The places an answer names stand on a map
under it. Tap a pin or a row for Apple's own card, with directions and what
Apple knows of the place. Tap the phone button to call. The phone asks before
it calls. Apple Maps gives the assistant no opening hours, prices or reviews,
so it looks for those on the web. An answer from a team has no map.

### Open an answer link or a stock chart

Tap an HTTPS link in an answer and check the destination before opening it.
The system browser shows the site separately from the conversation. Close
the browser to return to your draft. A site never gets the app's device
bridge. Opening a link is a manual action, not an assistant permission.

For a stock chart, open **+** in Assistant, choose the stock chart action,
select the exchange, and enter the symbol. Check the exchange, symbol and
time on the TradingView chart. Quotes may be delayed or differ from the
primary exchange. Choosing a symbol doesn't send the conversation to the
chart provider, and viewing the chart doesn't give the AI a live price feed.

### Search on this phone

With **Phone access** on, choose **+ → Search or read a page**. Select a
site, enter a search and tap **Open search on phone**. The site receives
the search terms. Your draft stays in the conversation. This works on iOS
and Android without a PC.

Scroll to the result, choose **Review visible text** and remove any private
details. **Add to draft** appends the text so you can edit it before sending.
The button at the top leads from a link you followed back to the first page.
Closing the search discards the preview.

When the assistant asks to search, check the site and query on its card.
Only **Send to assistant** shares the reviewed excerpt with the active AI.
In a team, the lead handles this action. With native Google sign-in, use
the manual draft flow to share an excerpt.

### Use a web page with one AI

On iPhone or Android, enable **Phone access** and choose **+ → Use a screen**.
Enter a public HTTPS address and describe the task. You can name the AI
in your request. Choose **Open in Zero** or use **Use in Zero** on a
supported link or search card. Check the site and the selected AI first.

**Start** shares your request, visible page text and control labels with
that AI. With Google sign-in, tap **Continue** to share each new screen.
The AI can scroll, expand sections and fill an empty search box. Review
the highlighted control before approving a button press, selection or
other input. Touch the page to take over. Keep sign-in, private forms
and payments under your own control.

This works without a PC. A site may send a phone on to other addresses, and
a link to another site shows that site's name before you approve it. The
title always names the site you are on. The AI reads nothing on another
site until you tap **Start** there. A result in chat quotes new text seen on
the page after a tap, and every ending leaves a link to the page you opened.
If the outcome is unclear, check the site before trying again to avoid
submitting a request twice.

### Optional screen control through a PC

When the paired PC offers approved phones, open the phone assistant's
settings and choose **Control other app screens**. The default is **Use
this phone only**. Select a specific device to allow screen tools through
the PC. The assistant cannot choose a different device. Losing the connection
or turning off phone access clears the choice.

### Run a saved mini-app

In **Tools & connections → Mini-App Studio**, tap **Run** or choose **Edit
code** and **Save & Run**. Close the preview to return to the list. The
phone opens the saved revision in a separate view. The preview has no
assistant bridge, and its sandbox allows local scripts while blocking
external resources. Saving code from chat never starts it automatically.

**Delete** in this sheet asks once more. The phone keeps up to 24 mini-apps,
40 skills, 24 routines and 16 MCP servers. When a list is full, delete one
first: the app never drops a kept one by itself. Routines have no list here:
the assistant shows and deletes them when asked, and a one-time routine
leaves by itself after it has rung.

### Bring content from another app

Opening an app does not give the assistant access to its private messages.
For example, to ask about a KakaoTalk conversation, copy just the lines you
want to discuss. In the phone assistant, open **+**, choose the app connection
controls, and paste the text. Review it before adding it to the draft. You
can also attach a screenshot manually without granting tool access.

- **iPhone:** In Shortcuts, use **Open App** to choose an app that is not
  listed. Give the shortcut a distinct name. Enter that name in the assistant
  and check it before running it. The shortcut runs as configured in Shortcuts;
  it may perform more than one action. To share a screen instead, give the
  ZeroIDE image action the output of **Take Screenshot**. Run that shortcut
  on the screen you want to share, then import the result in ZeroIDE. There
  is no continuous capture. Protected screens may not appear.
- **Android:** Share one image or a selection of plain text to ZeroIDE Mobile
  from the source app. Open the import control in the assistant. This does
  not grant access to the rest of the app or the photo library.
- **Gmail:** Connect a Google account separately for read-only access, even
  if another provider answers your chats. Choose a message to preview its
  plain text. The assistant does not open attachments or render HTML mail.
  Disconnecting the mailbox locally is distinct from withdrawing the app's
  authorization in your Google Account.

Opening a preview is not a request to the AI. Check the selected provider,
remove private details and press **Send** only when ready. Sent text becomes
part of the conversation. The PC Work connection is not required.

### If something stops working

| Symptom | What to check |
| --- | --- |
| Only task status is visible | Check the PC link, the correct phone and **Full mobile access**. Update an older PC if prompted. |
| The phone asks to reconnect an account | Open the native account sheet and check the provider sign-in or API key. |
| The provider reports a limit | Check usage and wait before trying again. Re-pairing the PC cannot restore quota. |
| A connection drops during an action | Check the conversation or destination before retrying. No action is replayed automatically. |
| A phone action is missing | Expand **Available actions** and check the platform, OS permission and any required account. |

For support, use the failure category and the step that failed. Keep
credentials, phone numbers, message text and transcripts out of reports.

### Optional delegated calls on the PC link

This section applies to clients using a **PC assistant**. It is not a
capability of the installed app's phone assistant. The phone can still open
its own dialer for a number you confirm.

An external phone call uses an existing
[OpenClaw voice-call gateway](https://docs.openclaw.ai/plugins/voice-call)
on the PC. The chat assistant can help draft the question. The gateway's
realtime voice speaks to the recipient. A coding CLI or a mobile voice
subscription alone supplies no phone line.

1. Use a dedicated private gateway with an outbound Twilio or Telnyx number,
   a supported [realtime voice provider](https://docs.openclaw.ai/plugins/voice-call/realtime-and-streaming)
   and a verified carrier webhook. Keep the operator gateway on loopback.
   Only the carrier webhook and media route need public reachability.
2. In the gateway's JSON config, specify `gateway.port` and enable
   `plugins.entries.voice-call`. In that entry's `config`, set
   `enabled: true`, `provider`, `sessionScope: "per-call"`,
   `inboundPolicy: "allowlist"`, `realtime.enabled: true` and an explicit
   `realtime.provider`. Leave streaming and automatic callbacks off.
   For captions and summaries enable `live.transcript` and `reports.enabled`.
   Keep other personal data and tools out of the voice session.
3. Create a dedicated private WebChat session with no external delivery
   route. The [gateway tool policy](https://docs.openclaw.ai/gateway/tools-invoke-http-api)
   must permit `voice_call` and, for captions and summaries, `sessions_history`.
   Set these in the PC app's environment only. Never commit them or put
   them in the phone app, QR, screenshots or logs.

   | Variable | Value |
   | --- | --- |
   | `ZEROCODE_PHONE_VOICE_CONFIG` | Absolute path to the gateway's strict JSON configuration |
   | `ZEROCODE_PHONE_VOICE_GATEWAY_TOKEN` | The gateway's private operator token |
   | `ZEROCODE_PHONE_VOICE_SESSION` | The dedicated session key, separate from main and global chats |

4. Enable full mobile access after configuring the gateway. Select a PC
   assistant. On the phone, pick or enter a number. Review the
   international number, voice provider, request and possible charges.
   Confirm once. The opening identifies the AI and asks for permission
   to continue. The brief requests information only, with a two-minute
   limit. Stay available to hang up. Carrier, voice and report fees can
   apply. Check applicable consent and transcription rules before use.

The PC spends the grant before sending the request. A timeout does not
trigger redial. If the outcome is unclear, check the gateway or carrier
before authorizing another attempt. A spent grant can be renewed on the
PC with **One more AI call** without closing the conversation.
The phone can show only the current
call's returned notes. A late report can be retrieved with **Check
status**. Closing the app alone does not confirm a hang-up.

## How it fits together

```mermaid
flowchart LR
  QR[PC's app QR code] -->|camera| Native
  Native[Flutter app: lib/] -->|POST /api/pair, then the token| Store[(Keychain / Keystore)]
  Page[Bundled phone page in a WebView] -->|ZeroIDEApp.postMessage| Native
  Native -->|zeroideReply| Page
  Native -->|Work or selected IDE assistant: pinned TLS| PC[PC phone listener]
  Native -->|Assistant: phone account| AI[Selected AI provider]
  Native -->|Assistant: phone grant and OS checks| Phone[Phone actions]
```

- `lib/connection.dart` reads the QR code and talks to the PC.
- `lib/src/controller.dart` holds the app's state: start, scanning, pairing,
  paired, and held until the PC approves the phone again. It saves, restores
  and forgets the pairing.
- `lib/src/protocol.dart` holds the request allowlist shared by the bridge
  and transport. Work history uses `POST /api/panes/history`. The app handles
  `POST /api/assistant` locally by default. A compatible, authorized
  `GET /api/panes` can add IDE agents to the picker. Only an explicit
  selection enables the corresponding PC conversation. Phone credentials,
  tool permissions and local previews never become part of that selection.
  The installed app keeps its current layout
  with older PCs. It shows status and previously allowed actions while the
  PC waits for an update or restart.
- `lib/src/bridge.dart` keeps local `DEVICE` actions on the phone.
  `accounts` opens the native sheet and `home` leaves a standalone chat.
  Both take no parameters. Other actions use `lib/src/device_actions.dart`.
  An interim `listen` reply uses status 102 and the active request ID.
  Only the final result resolves the pending request.
- `lib/src/assistant_tools.dart` defines the supported tools, availability,
  consent cards and draft suggestions. `lib/src/direct_assistant.dart`
  enforces the effective permissions again before execution. A PC grant
  never becomes a saved phone preference.
- `bin/bundle_web.dart` builds the page from `ui/phone` and `ui/tokens.css` of
  this checkout at every build. No copy of the page is committed.

## Page bridge

The page sends one request as a JSON string:

```js
window.ZeroIDEApp.postMessage(JSON.stringify({ id, method, path, body }));
```

`id` is an integer above 0, and `body` is an object, null or absent. The app
answers with `window.zeroideReply(id, status, value)`. The value reaches the
page as `JSON.parse` of a string, never as an object literal. Status 0 with
value null means that no answer came, or that the app did not send the
request (a path off the list, a write before the PC confirmed
`appProtocol: 1`, more than 8 requests waiting, or a body over 8 KiB).
Only an assistant message can include up to 512 KiB of additional base64
data for one JPEG. The app sends that message to the selected AI, not the PC.

A reply that arrives after the page closed goes nowhere. The PC confirms a new pairing at its first
authorized status, and until then it answers 401 to every other request of
that pairing. A 401 to a read that the page sent before any status of this
pairing was answered therefore reaches the page as status 0. The app then
asks the status itself, unless a status is already waiting. A 401 to that
status, or to any request sent after a status was answered, erases the
pairing.

A route that shows a certificate other than the paired PC's, or one outside
its dates, ends the request before anything is sent, and the app tries no
other route. The page gets status 0, as for no answer. The app shows "Not
verified" and says what to check: the phone's date and time, the PC's
network, and a new QR code from that PC. The pairing stays until the person
forgets it. A pairing request that meets such a certificate says the same.

The app reads two fields from an authorized `GET /api/status`:

- `appProtocol`: writes stay closed until it is `1`. Another value shows an
  update hint, and the page can still read.
- `appRoutes`: `{direct, tailnet, relay}`. The app saves new addresses for
  the same certificate and uses them for the next requests. The page gets
  the status without this field.

The page asks for the status when it opens. After a lost connection the
app checks the status on the next successful list read or early 401.
Overlapping requests share one check. While it waits, an already verified
pairing can still request PC stop or hang-up. Blocked requests are never
replayed.

### Approval again on the PC

A 403 with the body `{"error":"reapproval-required"}` does not erase the
pairing. The PC still knows this phone and its token, but the person at the
PC must approve the phone again. Only this exact answer counts. Any other
403 reaches the page as before, and a 401 erases the pairing as before.

The answer can come to any request of the pairing: the page's status, list
reads and writes, or the app's own status. The app then closes the page and
its bridge, so nothing of the page stays on screen. Replies that arrive
later for that page go nowhere: a late 200 opens nothing, and a late 401
erases nothing. The token stays saved, so the phone needs no new QR code.

The app shows "Approve this phone again on your PC" and names the place:
the mobile app link in ZeroIDE Settings on the PC. While it waits, the app
sends nothing by itself and runs no timer. "Check again" sends one
`GET /api/status` with the saved token, and the button waits for its
answer:

- 200: a new page opens, with nothing of the old one. That status decides
  writes and routes as any status does, so writes open only for
  `appProtocol: 1`. A write the PC refused is never sent again.
- 403 `reapproval-required`: the app says that the PC has not approved the
  phone yet.
- 401: the app erases the pairing, as for any 401.
- No answer, or a certificate that is not the paired PC's: the app says so
  and keeps waiting.
- Any other answer: the app says that the PC did not confirm the phone.

**Open personal assistant** on that screen opens the phone's own assistant,
which needs no PC. The connection to the PC closes first, the PC is asked
nothing, and none of its work shows there. **⋯ › Back to start** returns to
this screen.

"Forget this PC" stays on that screen. Approving the phone again on the PC
gives back reading only. A write that the PC has not allowed again gets the
PC's usual 403, which reaches the page.

## Routes

A QR code and a saved pairing name one, two or three routes. Every route
reaches the same PC, the same certificate and the same pairing:

- `direct`: the PC's private IPv4 address (RFC 1918) and port.
- `tailnet`: the PC's Tailscale IPv4 address and port. The app takes only an
  address in `100.64.0.0/10`, outside `100.115.92.0/23` and other than
  `100.100.100.100`, with a port from 1024 to 65535.
- `relay`: an operator's relay, by public name or address
  (`relay/README.md`).

The app tries `direct`, then `tailnet`, then `relay`. A direct or tailnet
route that was offline goes last for 30 seconds, so the next request does
not wait on it again. A write tries the route of the last answer first and
then the others in that order, so nobody who pressed waits on a route that
may still be offline. Every route ends in TLS at the PC with the pinned
certificate, the name `phone.zeroide.invalid`, and the same Host and Origin.
A route that shows another certificate stops the request, and the app tries
no other route. Only a route that took no byte gives way to the next one. A
read whose answer was lost goes once more, on the next route. A write that
went out never goes again. The page never sees a route.

A pairing with only `direct`, only `relay`, or both, works as before.

### Tailscale in the app and in the browser

The browser phone link and the installed app use Tailscale differently:

- The browser opens the PC's `ts.net` name. Tailscale Serve on the PC ends
  TLS with a Tailscale certificate and hands the request to the window on
  loopback, with the person's Tailscale login in a header.
- The installed app uses no Tailscale Serve, no MagicDNS name and no `ts.net`
  certificate. It opens TCP to the PC's Tailscale IPv4 address through the
  Tailscale app that already runs on the phone. TLS ends in the PC's app
  listener, with the certificate from the QR code. The app sends no
  Tailscale identity.

The app never signs in to Tailscale, installs it or turns it on.

Limits of the tailnet route:

- It works only while Tailscale on the phone is connected to the PC's
  tailnet, and the tailnet's access rules let the phone reach that port.
  Otherwise the route is offline, and the app goes on to the relay if the
  pairing has one.
- IPv4 only: no Tailscale IPv6 address and no MagicDNS name.
- The PC names its Tailscale address in the QR code and in an authorized
  status. A saved address stays until a status names another one.
- Some mobile networks use `100.64.0.0/10` themselves. With Tailscale off,
  another host there could answer at the PC's address. It cannot show the
  pinned certificate, so the app sends nothing and shows "Not verified" for
  that request.

## Requirements

- Flutter 3.41.7 with Dart 3.11.5 (`flutter --version`).
- iOS: Xcode with an iOS device or simulator runtime, and an Apple
  development team for a device build. The app needs iOS 15.0 or later, the
  lowest version current Xcode builds for. The phone link in a browser keeps
  its own requirements.
- Android: JDK 21, Android SDK platform 36 with build tools, and NDK
  28.2.13676358 (Flutter's default). Set the JDK for the shell:

  ```sh
  export JAVA_HOME="$(/usr/libexec/java_home -v 21)"
  ```

## Checks

Run these from `mobile/`:

```sh
flutter pub get
flutter analyze
flutter test
node --test test/orca.test.mjs
node ../ui/tests/phone-page.mjs
```

`flutter test` compares the generated test asset with the checkout.
Flutter may cache native assets independently. After changing `ui/phone`,
`ui/marks` or `ui/tokens.css`, run `flutter clean`, `flutter pub get` and
repeat the tests before packaging. Compare the packaged
`flutter_assets/assets/phone_page.html` with a fresh bundle as well.
One test runs JavaScript through `node` and skips itself when
`node` is missing.

To see the page alone:

```sh
dart run zeroide_mobile:bundle_web --output=/tmp/phone_page.html
```

A release build refuses a `ui/phone/phone.js` whose code does not read the
`ZeroIDEApp` channel and take replies at `zeroideReply`. A comment that names
them is not enough. To check that refusal without a build:

```sh
FLUTTER_BUILD_MODE=release dart run zeroide_mobile:bundle_web --output=/tmp/phone_page.html
```

## Configure Google sign-in at build time

This is a publisher task. A person signing in should never have to enter a
client ID or client secret. In one Google Cloud project, enable the Gemini
API, configure consent and test users, and register the app for each OS.
Account selection is not proof of Gemini access: check the first reply too.

- **iOS:** register `dev.zerocode.mobile` as an iOS OAuth client. Put
  `ZEROCODE_GOOGLE_IOS_CLIENT_PREFIX = <prefix>` in the ignored
  `ios/Flutter/Signing.xcconfig`. Use just the part of the client ID before
  `.apps.googleusercontent.com`. The build registers its reversed URL
  scheme alongside the app's existing OAuth callback.
- **Android:** register `dev.zerocode.mobile` and the signing certificate's
  SHA-1 for each signing identity you ship (debug, release, Play App Signing).
  Create a **Web** OAuth client in that project as well. Pass its full public
  client ID, **not** the Android ID or a secret, to `flutter run` or
  `flutter build` with `--dart-define=ZEROCODE_GOOGLE_ANDROID_SERVER_CLIENT_ID=<id>`.
- **Both:** `--dart-define=ZEROCODE_GOOGLE_PROJECT_ID=<project-id>` sets the
  optional quota project for native OAuth Gemini requests. Only use a project
  the account is allowed to charge. Do not distribute desktop credentials or
  a PC session with the app.
- **Standalone assistant.** Google sign-in and Gemini API keys use the public
  Gemini API on the phone. No PC, Antigravity credential or relay is required.
  An old Code Assist login cannot be used for this connection. Sign in again
  with the registered mobile app or provide a Gemini API key. The phone access
  switch and individual OS permissions still apply.

For an assistant-only client, select the [AI agent designation](https://support.google.com/cloud/answer/15549257)
and keep unrelated sign-ins separate. While OAuth is in testing, add only
the developer accounts that will test the app. Enable the Gemini API and
declare the SDK's basic sign-in scopes and the Gemini scope requested by
the app. A quota project requires the tester to have permission to use it.
Review Google verification, eligible regions and billing before publishing.

Before distributing, test the signed build on both platforms. Cancel at
account selection, retry, grant Gemini access, send a message, restart,
and disconnect. Verify that the phone access switch did not change and
that the Work connection stayed separate. In an unconfigured build, the
Gemini sheet should instead explain the available alternatives.

For Gmail, enable the Gmail API and configure consent for the restricted
[`gmail.readonly` scope](https://developers.google.com/workspace/gmail/api/auth/scopes).
Complete Google's applicable verification requirements before distribution.
Test with a dedicated mailbox, including cancellation, a different Google
account for Gemini, disconnect during a read, and revocation of phone access.
Never include mailbox data or credentials in a bug report.

## Android

A debug build installs with Flutter's debug key:

```sh
flutter devices
flutter run -d <device-id>
```

A release build needs your own upload key. The build never signs a release
with the debug key.

1. Make a key once, outside the repository:

   ```sh
   keytool -genkey -v -keystore ~/zeroide-mobile-upload.jks -keyalg RSA \
     -keysize 2048 -validity 10000 -alias upload
   ```

2. Write `android/key.properties`. Git ignores this file.

   ```properties
   storePassword=<the store password>
   keyPassword=<the key password>
   keyAlias=upload
   storeFile=<absolute path to zeroide-mobile-upload.jks>
   ```

3. Build and install:

   ```sh
   flutter build apk --release
   adb install build/app/outputs/flutter-apk/app-release.apk
   ```

   For the Play Store, build `flutter build appbundle --release` instead.

## iOS

1. Write `ios/Flutter/Signing.xcconfig` with your team ID. Git ignores this
   file.

   ```
   DEVELOPMENT_TEAM = <your team ID>
   ```

   If you choose the team in Xcode instead, Xcode writes it into
   `project.pbxproj`. Do not commit that change.

2. Build and install on a connected iPhone:

   ```sh
   flutter devices
   flutter run -d <device-id> --release
   ```

   `flutter build ipa --release` makes an archive for distribution. The first
   iOS build resolves the plugins' native dependencies.

The bundle ID is `dev.zerocode.mobile` on both platforms.

For an Apple Silicon simulator, select the simulator in Xcode and use the
default signing settings. If Flutter's universal simulator build fails at
`lipo -verify_arch` even though `lipo -info` lists both slices, build the
active simulator architecture alone. Do not disable code signing: the
simulator needs a signed application identity for Keychain access.

## Privacy and storage

- The token is saved with `flutter_secure_storage`: iOS Keychain
  "when unlocked, this device only", not synced; Android Keystore. Android
  backup and device transfer are off (`android:allowBackup="false"`,
  `res/xml/data_extraction_rules.xml`).
- The page is a local document. Its CSP allows only its own inline blocks
  by hash. It blocks every connection, frame, worker and form target. The
  WebView denies camera, microphone and location requests. Navigation away
  from the page is blocked. An unexpected page load stops the session's
  bridge. Confirmed answer links open outside this WebView.
- A catalog search or a page task opens a separate WebView with no app
  bridge. It opens public HTTPS addresses only, and its title names the site
  that is showing. A page cannot start another app. An iPhone still hands a
  pressed link to another site to that site's app, when one is installed and
  claims the address. Reading an excerpt requires a tap, excludes input fields,
  and opens an editable native preview.
- A web search sends its terms to Exa or Parallel over HTTPS, without a key
  or an account. No other part of the conversation goes with them. Exa also
  gets the address of a page that a search found and the phone cannot read. It
  never gets an address from the conversation.
- A place search sends its words, and the spot to look around, to Apple Maps.
- A saved conversation keeps the links under its answers. Of a place on a map
  it keeps only Apple's identifier. The phone asks Apple Maps for the rest
  each time it draws the map after a restart.
- WebView debugging is on in debug builds only.
- A record the app cannot parse is erased. A store that fails to answer
  keeps the record, and the start screen offers "Try again" and "Forget this
  PC".

## Icons

The icons come from `ui/phone/icon.svg`. To make them again after that file
changes (with `rsvg-convert` and ImageMagick):

```sh
for pair in mdpi:48 hdpi:72 xhdpi:96 xxhdpi:144 xxxhdpi:192; do
  rsvg-convert -w "${pair#*:}" -h "${pair#*:}" ../ui/phone/icon.svg \
    -o "android/app/src/main/res/mipmap-${pair%%:*}/ic_launcher.png"
done
sed 's/ rx="14"//' ../ui/phone/icon.svg | rsvg-convert -w 1024 -h 1024 \
  | magick - -background '#0a0a0a' -alpha remove -alpha off -strip \
    PNG24:ios/Runner/Assets.xcassets/AppIcon.appiconset/Icon-App-1024x1024@1x.png
```

The Android adaptive icon (`res/drawable/ic_launcher_foreground.xml`) draws the
same path from the SVG.

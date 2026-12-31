# Changelog

## 0.1.0 (not yet published)

The first version anyone else can try: an **early preview**, for trying out on
your own machine or a private network.

What is in it:

- Waves edited live by several people in the browser, with cursors, threads,
  inline replies, bold, italic and links.
- Full and read-only access for each participant.
- Playback of a wave's whole history, from a log in which each entry carries
  the hash of the one before.
- Search as you type, and contacts.
- Unread state for each message.
- Optional notifications by email, signed with DKIM and sent through a relay.
  Not yet tried with a real provider.
- Limits on sign-in attempts, requests, updates, connections and mail.
- One container for Fedora Server 45, run by systemd through Quadlet, with a
  setup command and guides for people and for agents.

What is not: TLS in the server itself, password changes, private replies in the
web client, participants by email, attachments, robots and federation. The README's "Known limitations"
has the list.

Stores made by this version will be upgraded by later ones, but not the other
way round: copy the data directory before you update.

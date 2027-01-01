# Privacy

Liquify has no servers that collect anything: no analytics, no crash reports, no advertising ID.
Your library, history, Wrapped, settings and sign-ins stay on your device, readable only by you.
A backup you make holds your playlists, hearts, history and settings, never a sign-in, and goes only where
you save it. *Sign out* deletes a sign-in, and [uninstalling](../README.md#-faq) tells you which folder holds the rest.

To do what you ask of it, Liquify talks to these services. Each one sees your internet address,
as with any website, and has a privacy policy of its own.

| Service | When | What it gets |
|---|---|---|
| YouTube Music (Google) | Home, search, playing or downloading a song, and finding your Spotify songs there | What you search for and which song. Searching and playing are signed out; your library and likes use your sign-in, if you signed in |
| Spotify | Only after you sign in | Your sign-in, the pages you open, what you like. What you play, when Spotify's own player plays it |
| SoundCloud | Home, search, playing a song from it | What you search for and which song; your sign-in, if you signed in |
| [LRCLIB](https://lrclib.net) | A song plays with the full player open, or you open its lyrics | The song's title, artist, album and length |
| Google Translate | Only if you choose a language for lyrics (the globe beside them) | The lines of the lyrics, without the song's name or your sign-in |
| [ListenBrainz](https://listenbrainz.org) | Only if you connect it in *Settings → Account* | The title, artist, album and length of every song you hear at least half of, and when. Your profile there is public |
| [Radio Browser](https://www.radio-browser.info) | You open Radio, search it or play a station | Your country (from your time zone or your phone's settings, for what's popular near you), what you search for, and which station you play. The station itself sees your internet address, as with any radio on the web |
| GitHub | About once a day, to see if there is a new version | Nothing else. Switch it off in *Settings → About* |
| Liquify's Jam relay (on Cloudflare) | Only while you are in a Jam | The name and picture you show, what plays and what guests ask for. It passes them on, keeps no log, and the room is deleted when the Jam ends |
| Discord | Only while Discord runs on your computer | The song you listen to, for your status there. Switch it off in *Settings* |
| Mozilla and Google downloads | Linux, the first time Spotify's own player is used | Nothing else: it fetches the Widevine module, as Firefox does |

Questions: [open an issue](https://github.com/Abbas-AG/liquify/issues).

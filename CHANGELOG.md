# Changelog

The engineering details behind each change live in [docs/TECHNICAL.md](docs/TECHNICAL.md) and in the code's comments.

## Liquify 0.11.0 (beta)

**New**

- **Liquify speaks Arabic**, with the whole window mirrored as it should be. It follows your system's language, or choose one in Settings → Desktop → Language. Anyone can [add another one](docs/TRANSLATING.md) without building anything.
- **Internet radio.** More than 50,000 stations from everywhere, by name, country or kind of music, and what's popular near you. Press the heart to keep one. It shows the song a station says it plays, and comes back by itself when the connection drops.
- **Backup and restore.** One file with your playlists, hearts, history and settings (Settings → Library). Restoring adds to what's there and deletes nothing. Your sign-ins stay out of it.
- **Smart playlists** that fill themselves: Most played, Recently added, Not heard for a while.
- **Thirteen mini players**, from a single round cover to a tower with every button, one with the lyrics and one with what comes next. Right-click the mini player for the next one, or pick it in Settings.
- **Louder than 100 %** (Settings → Sound): the volume goes up to 150 %. A limiter turns the loudest moments down smoothly just before they come, so the sound doesn't crackle as it does when it's simply turned up. At 100 % and below nothing changes.
- **Add songs to your YouTube Music playlists** from any of its songs' menu, as with Spotify's, or start a new one there. A song that's in the playlist already isn't added twice.
- **Any song can go into a Spotify playlist.** "Add to playlist…" shows your Spotify playlists too for a song from YouTube Music, SoundCloud or your files: Liquify finds the same recording on Spotify and adds that one.
- **ListenBrainz** counts what you play from every service in a free, open profile (Settings → Account).
- **On phones: a widget** for the home screen, and **Android Auto** with your playlists, downloads and liked songs.
- **On Android, choosing a file works** (restoring a backup, importing a playlist).

**Changed**

- **A new icon**: a running note in Liquify's own glass, over the grooves of a record.
- **Every small window flows out of what you pressed and back into it**: menus, the volume, dialogs, the heart's card and the Jam's panel, as the messages already did. Most of them used to just be there, and were gone at once.
- **Just "Liquify".** "Frozen" is now only the name of the winter look, which is off until you turn it on in Settings.

**Steadier**

- **Spotify smart shuffle plays Spotify's songs only.** In a list with songs from several services (Liked Songs, for one) the YouTube Music and SoundCloud ones sit out, and when the list is over more of Spotify's suggestions follow, not YouTube Music's radio. Turned on while that radio played, it changed nothing; now your list starts again after the song.
- **Your YouTube Music sign-in lasts.** Taken from your browser, it ended after about an hour and asked you to sign in again, because Google had changed its key in the browser. Liquify now goes on with the new one by itself.
- **The theme picker shows every theme in its own colours.** With a theme that turns everything into one colour or black and white, the other themes' pictures were turned with it.
- **Quitting no longer ends in a crash now and then** (Linux). Everything was saved by then, but the desktop could report one.
- **A like SoundCloud doesn't take isn't lost.** SoundCloud now takes likes only from a browser and answered Liquify with "403 Forbidden". The song stays liked in Liquify, and a button opens it on SoundCloud to like it there too.
- **Liking a YouTube Music or SoundCloud song on Spotify works when Spotify is busy.** The song was looked up through a service that all apps share, which often answered "Spotify is busy". Liquify now asks over your own Spotify session first.
- **Your playlists are there when you add a song.** Right after the start Liquify could say you have none, and it offered only the first 50.
- A SoundCloud song says SoundCloud in the full player. It said YouTube Music.
- **A radio station comes back** also when the network is away for longer than a moment.
- **A library Liquify may only read shows what's in it.** It looked empty, though nothing was lost.
- **Logging out or a crash of the desktop no longer costs you your place.** Liquify saves the song, the queue and the time you listened before it goes.
- **"Restart" restarts** on Android and in a copy built from source. It only closed Liquify there.

## Frozen 0.10.1 (beta)

- **Lyrics in your language.** The globe in the lyrics panel translates them into one of 31 languages, each line right under its own, also in songs that mix languages. It stays on for the next songs. Asked for by Devusiks (issue 4).
- **Messages come out of the player bar at the play button**, not at the middle of the window.
- A list taller than the window no longer lies beneath the window's own buttons.

## Frozen 0.10.0 (beta)

**Spotify**

- **Only the song you picked is heard.** When another of your devices had the music, or Spotify remembered an earlier session, Spotify's player first played that song for a moment and then yours. Songs picked in quick succession were all heard in turn. Now it stays silent until your song is in.
- **Shuffle and repeat work again in Spotify's player.** Liquify pressed buttons that are missing for a moment at every start, and told you Spotify was busy. It now uses the player's own interface, together with the start, and tries again quietly.
- **"Spotify is busy" is rarely in your way.** Liquify says it only when something you asked for has to wait. Search shows YouTube Music's answers in the meantime.
- **Pressing Next or Previous quickly counts every press.** Four quick presses used to move two songs.
- **Up next is what Spotify really plays next**, also shuffled, and after a list's end.
- **Search results and sorted lists play as lists in Spotify's player.** Only the first song did, and a song past row 200 started the first one.
- **It recovers by itself**: a start without a connection waits for it, a crashed player goes on with its song, and a player that doesn't answer is started afresh.

**Windows**

- **The picture and your clicks are in the right place on older Intel graphics** (HD Graphics 4000 to 5200). The whole window was drawn a title bar too low there when maximized, so every click landed beside what you meant.
- **The first window fits your screen**, also at 150 %, and a maximized one stays maximized when the scale changes.
- **A taskbar that hides itself comes up again** over a maximized Liquify.
- **A click on the tray icon hides Liquify when it's in front.** It never did.
- **Restarting is quicker**: up to 6 seconds less after an update or a crash.
- **When Liquify can't start, it says why.** Without a graphics driver that has OpenGL it used to vanish without a word.
- **Uninstall removes everything it should**, and an old `liquify.exe` opened again leaves the newer one alone.
- Windows' proxy setting is followed, and the media controls show the cover of your own files.

**Everywhere**

- **Downloads finish.** Close Liquify in the middle of a playlist and the rest goes on at the next start.
- **A full disk is dealt with**: songs kept from long ago make room for new ones, and Liquify says so when that isn't enough.
- **Songs you move or rename keep their playlists and hearts.**
- **Songs from YouTube Music start more reliably.** YouTube refuses about 3 in 10 new signed-out sessions for good, and Liquify now asks for another one.
- **Without a connection**, Library keeps Liked Songs and your own playlists, and covers that couldn't come arrive once it's back. A song that takes longer than 8 seconds says what it waits for.
- **Less memory after a lot of skipping**: 100 quick skips left 271 MB in use, now about 100.
- **Searching shows the songs on your device at once**, however slow a service is.
- **Very large libraries are quicker**: opening the list of 50 playlists took 14 ms, now under 1; taking a folder of 5,000 songs off the list took 1.3 seconds, now 0.02.
- **On phones by Tecno, Infinix and itel** the music no longer stops between two songs with the screen off, and the lock screen's cover comes when the connection is back.
- **Wrapped opens on last year** until the new year has its first song. One song started on the first of January was enough for an empty page.
- **The player stays at the window's edge** when you resize or maximize it. It came after half a second later, with a piece of the full player showing through.
- Keyboard shortcuts and a phone's Back button work after a text field has closed, Home shows today's date after hours in the background, and seeking stops at a song's end.

## Frozen 0.9.0 (beta)

- **Jam, made simple.** One screen shows who's here, what plays and what's next, with **Add songs** always at the bottom: it searches right there. Anywhere else in Liquify, the + beside a song or "Add to Jam" in its menu does the same, and every song shows who added it.
- **Adding a song always answers.** It says when the song is in, or why it can't be. It used to do nothing if you were on Search already, the song's menu opened beneath the Jam's panel, and a song the host's player couldn't take was dropped without a word to you. Songs now join across services: one from Spotify, YouTube Music, SoundCloud or your own files is found where the host listens.
- **People's pictures are there**, from Spotify or YouTube Music (SoundCloud gives your name), also after the window was hidden and for someone who opened Liquify with the invitation. Without one you're your first letter in a colour of your own. Two people with the same name are told apart.
- **The host has two switches**: whether everyone hears the music on their own device or only the host's plays, and whether guests may pause and skip. Anyone may add songs.
- **Listening alone again is one button: Leave.** As a guest, pausing pauses only you, unless the host lets guests control the music; playing a list of your own says that you're in a Jam, with a button to leave.
- **A Jam holds together better.** One song that can't play on your side no longer drops you out for good, two people who press Next together skip one song, a lost connection is tried again for as long as the Jam waits (5 minutes), and media keys and headsets ask the Jam like the buttons do. When the host closes Liquify the Jam ends for everyone, and says so.
- **A host with slowed songs** has guests who hear them just as slow.
- **Shuffle plays your list, and only your list.** Each song comes once before any comes again, and an artist's songs are spread over the whole of it instead of coming in clumps. Until now, songs from YouTube Music's radio got into the list once it had come near its end, long lists were shuffled from their first hundred songs, and a second press on Shuffle brought in songs nobody asked for.
- **You choose what Shuffle mixes in**: nothing (as it is at first), Spotify's suggestions, YouTube Music's, or both. Press Shuffle in the player, or the arrow beside a list's Shuffle button. Your choice is kept, and only what works with your accounts is offered. Up next says which songs were suggested.
- **What plays after a list is a setting of its own**: Settings → Playback → Keep playing after a list. Up next says where your list ends and the radio begins.
- **An artist's page shows five popular songs, then the albums.** "Show more" has the rest.
- **Spotify's hidden player starts sooner**: 4.9 seconds from the click to the sound instead of 8.7 when it wasn't running yet, 0.9 instead of 1.2 for the next song (medians on the PC it was measured on). It starts your song as soon as Spotify's page can take it.
- **Spotify's nearest server is used.** Spotify names a few and puts a far one first in some countries. Liquify times them once a day and asks the quickest first, from the next start on. Opening a playlist took 0.7 seconds instead of 1.8.
- **SoundCloud's preview songs start in half the time.** Many big artists have only a preview there, so Liquify plays the song from YouTube Music. It now looks for it when the list opens: 0.6 seconds instead of 1.2.
- **A lost connection no longer holds a song up.** When a server doesn't answer, Liquify opens a second connection after 0.3 seconds. It used to wait a second or more.
- **The window opens at the size you left it.** A maximized window isn't taken for a size.
- **Next at the end of a list is quicker** when the last song is hard to find on YouTube Music, and the play button shows that it's working on it.
- **Sign in once, in the browser you already use.** On a computer, Spotify's page opens in your default browser, and YouTube Music and SoundCloud take one click if you're signed in there: Liquify reads that one service's sign-in from Brave, Chrome, Firefox and their relatives, after you press Sign in, and nothing else. Your browser stays signed in. On Windows that works with Firefox; Chrome and Edge keep theirs to themselves, so there a window opens as before.
- **Your SoundCloud account**: likes, playlists, albums and the artists you follow are in Library, and what you played lately and what's new from people you follow is on Home. Hearts on SoundCloud's songs go to your likes there.
- **All your accounts on your phone with one code**: Settings → Account → Set up your phone hands over Spotify, YouTube Music and SoundCloud.
- **Signing in to Spotify on a phone** opens the phone's own browser, and Android no longer puts Liquify to sleep while you're there. Phones by Tecno, Infinix and itel froze it after 5 seconds behind the browser, so Spotify's answer reached nobody. "Copy link" opens the page in any other browser.
- **Settings shows the three accounts in one place**: who is signed in, Sign in and Sign out.

## Frozen 0.8.0 (beta) — The phone, made anew

- **Liquify on Android is designed anew.** Three places (Home, Search, Library), one dock with the song above them, and large sheets for what can be done with a song or a list. Settings, Wrapped, a Jam and the games are behind your picture. Bigger text, bigger things to press, and nothing twice.
- **The cover is always the right one.** However fast you skip or swipe, the old cover leaves as the old one and the new one comes in as the new one, together with its title. The covers around the song are there before you get to them. The radio that goes on after a list is asked for before its last song, so Next hardly ever waits at the end.
- **Twice as smooth on small phones.** Home scrolls at 60 frames a second on a phone where 0.7.0 managed 27 to 30. Liquify times your phone's graphics chip once and picks the glass it can draw; a fast phone keeps the see-through one.
- **It opens finished**: no black gap, no changing colours, no covers popping in. A page you open has its name, picture and colour from the first moment.
- **Lighter on the battery**: far less is drawn while a song plays, and nothing at all with the screen off. Snow is off on phones until you switch it on (Settings → Display).
- **It makes room.** Liquify turns itself down for a navigation voice, pauses for a call or a voice message and goes on by itself, and stops when another app plays. A headset's play button goes on with the last song as soon as Liquify is open.
- **Nothing ends the music**: a picture the graphics driver couldn't draw used to close Liquify, song and all, and so did opening a saved problem report. The report now goes to the app you pick (Settings → About → Send log).
- **A song only Spotify has no longer costs you your list.** It plays in Spotify's own player, and your order, Next, Previous and the queue stay as they were. Songs you pick in Spotify's player count in Recently played and Wrapped, and songs your country's Spotify doesn't have are no longer grey when they play from YouTube Music.
- **Without a connection**, Home, your library, lists you've opened and Search show what's kept, say so, and load the rest by themselves once you're back.
- **Playlists on your device take any song**, from Spotify, YouTube Music, SoundCloud or your files. "Add to playlist" shows them and your account's in one list, with their covers.
- **Search answers sooner**: when Spotify takes its time, YouTube Music's answer comes first.
- **Signing in to Spotify on a phone can't hang** any more.
- **Lists**: share one, or put all of it into the queue. Back finds it where you left it, what "Find in this list" finds stands above the keyboard, and what a field's × deleted stays deleted.
- **Lyrics** scrolled by hand find the song again after a moment, and are there at once in the full player.
- **A jump within a song is remembered**, even if Android closes Liquify right after it.
- **Larger text**: Liquify grows with the text size you set in Android. Changing that, or the phone's language, no longer restarts it and ends the music.
- **The app icon is sharp in every launcher's shape**, and takes your colours where your home screen tints icons.
- **Back closes the sign-in window** on Android 16 and newer, too.
- **Themes reach the edges of a phone**, are shown as phones where you choose one, and leave the status bar readable over every player.
- **Tablets** no longer show a window's buttons and handle.
- **Video stills lose their black bars**, and a single saved as MP3 has an album.
- **Smaller**: the APK is 58 MB instead of 64, and the fonts take less memory everywhere.

## Frozen 0.7.0 (beta) — SoundCloud, and songs that just play

- **SoundCloud, built in.** No account: search, Home, artists, sets, radio and pasted links, beside Spotify and YouTube in Search. Songs play on Liquify's own engine, download and save as MP3 like YouTube Music's. The few SoundCloud only hands out encrypted come from YouTube Music when the same recording is there, else they play in SoundCloud's own player, hidden inside Liquify.
- **Songs start sooner**: about half a second for one never played before, a third of that for the next in a list. On a slow connection (40 KB/s), where skipping through a list left most songs silent, each starts in about three seconds: the song you want gets the network first, and the others hang up until it's in.
- **A song no longer repeats its first second and stops.** The sound is decoded ahead on a thread of its own, so a slow download or a busy computer can't stutter it. A song that runs dry waits and goes on, and a broken one is fetched again, then skipped.
- **A connection that drops is waited out**: Liquify keeps the song's place for up to three minutes and goes on about two seconds after the network is back. Moving from Wi-Fi to mobile data in the middle of a song works too.
- **The cover belongs to the song.** With Spotify's player, the last song's cover could stay up, or come back for a moment, under the new title.
- **More ways to play each song**: a video YouTube took down gives way to another one of the same song, then to SoundCloud when the very same recording is there (never a remix or a cover), then to Spotify's player. Only then is it skipped, and Liquify says so. Where a network blocks YouTube altogether, songs come from SoundCloud.
- **Fewer songs "not on YouTube Music".** YouTube's search leaves out a song it has every other time; Liquify believed it, and kept that for three days. It asks again now, and covers, karaoke and censored versions are only a last resort.
- **Jump anywhere at once**, also in a song that's still coming in. In an hour's mix, only what you listen to and some minutes ahead is downloaded.
- **Times over an hour** read 1:21:05 on the player bar.
- **Your own Opus files play** (they were listed, but couldn't be decoded), and .caf, .mka and files with the wrong ending show up in Local Music.

## Frozen 0.6.1 (beta) — A timeline that behaves

- **Pointing at the timeline no longer moves the song's marker.** It slid by up to 10 pixels, most near the start and the end of a song, in Liquid Glass and the themes.
- **It glides while a song plays**, a quarter of a pixel at a time, instead of hopping a whole one. Phosphor, Dot Matrix and Inkpaper still go in steps: a terminal, a dot display and paper do.
- **Googol's timeline is Android's own**: the same thin wave at the same slow drift, running on faintly past the marker, and lying down when you pause.
- **Rolling Hills and Llama put the marker where you click at once**, as Windows XP and Winamp did, without a springy glide.

## Frozen 0.6.0 (beta) — Jam, and Rolling Hills with its visualizers

- **Jam: the same song, at the same moment, wherever you are.** Start one from Home or the player and share its code, QR code or link. Everyone who joins hears what you play, when you play it: pausing, skipping and moving through a song carry over.
- **Close enough to sing along to**: devices are lined up by what comes out of them, not by what the player says, and small gaps close by playing a touch faster or slower instead of jumping. If headphones still lag, each guest can shift their own timing.
- **One queue for everyone**: a panel beside the page (a sheet on a phone) shows who's here, what plays, and what's next with the name of whoever added it. The host decides whether guests may add songs, and whether they may pause and skip, and can remove someone.
- **Or one speaker and many hands**: in the same room, guests choose "On the host's speaker" and add songs from their phones.
- **For any account**: Spotify Free, YouTube Music or none. Each device plays the song itself; only your name and picture, the songs and the place in them are sent, never the music. Your own files play for guests from YouTube Music, when it has the song.
- **Spotify's own Jam too**: start one, or join by its link, from the same place. Spotify's rules apply there: hosting needs Premium.
- **Rolling Hills has the old visualizers**: Bars, Sea mist, Bonfire, Scope, Drift and Kaleidoscope, painted from the song's own sound, in the full player and the sidebar. The arrows under them go through them, album art included. (A song in Spotify's web player gives only its bass, so there they follow the beat.)
- **... and looks the part**: a blue taskbar for a player bar, Explorer's panes and round green Back in the sidebar, and a green hill under a summer sky behind the full player, by night in dark. A picture of your own goes there instead as `rolling-hills.jpg` in Liquify's settings folder.

## Frozen 0.5.6 (beta) — Where the song is, in every theme

- **Googol, Eleven Panes, Slide to Unlock, Rolling Hills and Inkpaper always mark where the song is** on the player bar and in the mini player. The marker was only there with the pointer on the bar.
- **Ulm's volume knob shows in the dark**: it was the same grey as the bar behind it.
- **Lights Out's line reaches both ends**: it stopped short of them in the full player.

## Frozen 0.5.5 (beta) — Hearts that say where, thirteen looks, two games

- **A heart says where the like goes**: a small S (Spotify), Y (YouTube Music) or screen (this device) at its foot, the full name when you point at it, and a message with Undo after you press. Right-click it (long-press on a phone) to see every place the song is liked in and switch each one.
- **Removing a like touches only what you meant**: in one place's own tab that place, and elsewhere a song liked in several places asks which.
- **New hearts go where you choose** (Settings → Library): the song's own account, both accounts, or this device. Your own files can be liked too.
- **Liked Songs in one list**, with tabs for Spotify, YouTube Music and this device.
- **Likes not sent yet survive a sign-in that ended**, and never go to another account.
- **Thirteen looks beside Liquid Glass** (Settings → Desktop → Theme): Eleven Panes, Googol, Slide to Unlock, Rolling Hills, Llama, Phosphor, Inkpaper, Walnut, Ulm, Dot Matrix, Baghdad Nights, Lights Out and Five Apples.
- **Two games** on the Wrapped page: First Notes and a cover puzzle.
- **Sort a list** by title, artist, album, length or last added. **Press ?** for the keyboard shortcuts.
- **Paused for half a minute, the sound output is closed** and opens again with Play: a quarter of the wake-ups.
- **Going back to Liked Songs is lighter**, covers are decoded once per album, and clearing a long queue is instant.
- **A damaged music file ends its own song**, no longer all sound.
- **Find in Local Music** takes words in any order, and accented capitals.
- **Smart Shuffle off keeps the song that's playing**, and a song that's twice in a list goes on from the right copy.
- **Long titles fit the full player.**

## Frozen 0.5.4 (beta) — Same loudness, drag the queue, playlist files

- **Same loudness for every song** (Settings → Playback, off at first): your own files, downloads and YouTube Music songs all play at one level, by their ReplayGain tags or measured once by Liquify; an album played in order keeps its quiet and loud songs as they are. Until now it was only for Spotify Premium.
- **Drag songs around in the queue** by the grip at the end of each, with the mouse or a finger. (Spotify's own queue can't be changed from outside.)
- **Playlist files (M3U)**: a local playlist saves as one (its page, the button beside Rename), and Local Music → Playlists → Import makes one into a local playlist. Songs from another computer's list are found by their folders and names.
- **Playing music draws a third as often**: each step of the progress bar redrew the whole window three times. Once is enough, which more than halves the drawing work while a song plays and nothing else moves (snow, the bass light).
- **A long list goes on after a restart**: from the 501st song of a list on (Liked Songs, say), nothing came after the song that was playing.
- **The song playing stays marked in its list** when Spotify plays it under its other ID: the mark went away with the next heart or download.
- **An unplugged music drive keeps its songs in Local Music and in your playlists**, also when it leaves an empty folder behind, and so does a folder that can't be read for a moment.
- **Snow and the bass light move together**: on a screen faster than 60 Hz each redrew the whole window on its own, and the snow kept its clock running beneath the full player.
- **A damaged library file no longer keeps Liquify from starting**: what can be read of your playlists, songs and history moves to a new file, and the old one is kept. Liquify looks for such damage once a week.
- **A full drive no longer keeps Liquify from starting**: it opens with your library as it is, and says that changes can't be saved.
- **A local playlist's buttons fit a phone**: Delete was outside the screen, beyond Rename.
- **One odd value in the settings file costs that setting, not all of them.**
- **A music folder you emptied is empty in Local Music too**: Liquify now tells it apart from an unplugged drive's empty folder, also for a drive inside a music folder.
- **The sleep timer goes by the clock**: the time the computer was suspended didn't count.
- **Taking a music folder off the list takes its songs along**: they stayed in Local Music for good. Songs in one of your local playlists stay.
- **Each local album has one card**: songs without an album artist could show the same album several times. Albums with a backslash in their name open.
- **Lyrics are looked up again when there were none**: one failed try, or lyrics added later, and a song never got them. The version closest in length is picked.
- **A cover that didn't download right is fetched again** instead of staying blank.
- **Settings stays clear of the account button** in a short window, and long messages on a phone's empty pages wrap.
- **An update waiting for a restart isn't offered again.**

## Frozen 0.5.3 (beta) — Find in a list, sleep timer, Play next

- **Find in this list**: playlists, albums, Liked Songs, Downloads and Local songs have a field that narrows them by title, artist or album as you type (`Ctrl F`).
- **Sleep timer** in the full player: the music pauses after 15 minutes up to 2 hours.
- **Play next** in a song's menu, also for one already in the queue; Add to queue now says it did.
- **Songs kept on this device show a small mark** in every list, and stay playable where Spotify says "Not available here".
- **The rest of the list survives a restart** when a queued song was playing, and the songs still waiting in the queue too.
- **Closing the computer mid-song loses nothing**: changes to the queue are saved as they're made, and the place in the song every half minute. Only a normal quit saved them.
- **Shuffle goes on in the same order after a restart**: it was shuffled anew, and songs already played came back. Songs you queued keep their place in it.
- **Playing your own music files no longer changes their dates**: Local Music read them all again at the next start, and sorting by date or a backup saw them as new.
- **The keyboard works again after typing in a search field**: Space, Escape and the rest did nothing in the full player or a menu, or went to the field.
- **Messages show over the full player too**, such as when the sleep timer pauses the music.
- **Deleting a local playlist asks first**: there's no undo.
- **Skipping through songs no longer downloads every one of them**, only the one you stop at.
- **Searching YouTube Music finds many more albums**, and the Artists, Albums and Playlists tabs show their results as a grid.
- **Spotify Premium connects by itself when Liquify started offline.**
- **Hearts, searches and Local Music keep working while a big library is scanned or imported**: they waited until it was done.
- **Easier to read**: labels on dark glass stay clear over white covers, and light mode's colour is deeper, so buttons and the picked tab stand out. Search's tabs have more room on a phone.
- **Tabs and pages keep to their own content**: a slow answer for the Library tab, search or artist you had just left could still fill or replace the page you were on.
- **An open menu closes when the page changes**, and muting after a volume change from the keyboard mutes.
- **Removing a download frees its space**: the file stayed on the disk when the cache had it too.
- **Spotify Premium reconnects however long the network was away**: it gave up after about two minutes.
- **Previous works on a song restored at start**, and removing the download of the song playing no longer breaks seeking in it.
- **Adding a song on this device to a playlist can make a new one** on the spot; with none yet, it only showed an error.
- **Small phones**: the Downloads buttons, the tabs in Library and Local Music and the date on Home fit a 360 px screen.
- **On a phone**, tapping Settings inside one of its sections goes back to the list, and the queue is readable over a dark cover in light mode. Song titles have more room in narrow windows.
- **Adding to a playlist offers all of them**: the menu stopped at 14. It scrolls when it's taller than the window.
- **The Downloads page always plays the files on the device**, also with "Play everything from YouTube Music" off: they went to Spotify then, and needed a connection.
- **Updates are checked before they're installed**: the file has to be exactly the one GitHub has. They download straight to the disk instead of into memory (up to ~115 MB).
- **Downloading a list waits for the connection**: when it went away, every song left failed within seconds.
- **A download cut off half-way is made again**: on a phone, closing Liquify or running out of storage while a song was being kept left a song that ended early, for good.
- **Organizing music keeps names like "Song (Live)" whole** when two files would get the same name, and leaves no half files when a drive fills up.
- **Signing out empties the playing song's heart at once**, not with the next song.

## Frozen 0.5.2 (beta) — A portable Windows zip

- **Windows: `liquify-windows-x86_64.zip`, a portable Liquify for package managers.** With the file `liquify.portable` beside it, liquify.exe stays in its folder: no copy in Programs, no shortcuts, no entry in Settings → Apps, and no updates of its own (what installed it updates it). Windows may not show song notifications for it. `liquify.exe` on its own works as before.
- **Windows: `LIQUIFY_NO_INSTALL=1` turns off Liquify's own updates too**: Update put a copy in Programs all the same.

## Frozen 0.5.1 (beta) — Much less memory

- **YouTube Music's hidden player closes as soon as it isn't needed.** It only comes in for songs whose sound Liquify can't get directly, but it stayed for three minutes after each, and for good when a song wouldn't play at all: ~600 MB on top of Liquify's own.
- **Spotify's player isn't started for nothing** when everything plays from YouTube Music: searching uses YouTube Music, and a player that isn't used closes after a minute.
- **Both hidden players are lighter**: no offline copy of the web app (~100 MB and seconds of work on every new version of it), and freed memory goes back to the system.
- **A song that YouTube cuts off no longer stops the music**: after 12 seconds of nothing, the list goes on.
- **A refused sound address gets one more try** with a fresh session before the hidden player comes in.
- **Liking a song and taking it back at once now sticks**: the like already on its way used to win on Spotify.
- **Songs on an unplugged drive stay in your library and playlists**: scanning without the drive used to drop them.
- **Likes and playlist changes made offline are kept** and sent when the connection is back; some were dropped when the sign-in needed renewing at that moment.
- **Very long lists keep only the covers near the ones on screen.**
- **Phone: the greeting on Home is no longer cut off** by the Wrapped and Downloads buttons.
- **Phone: a little less left behind**: covers cached for other pages go when Liquify leaves the screen, and commands to the hidden player no longer leave a bit of memory behind each time.

## Frozen 0.5.0 (beta) — Downloads, and smoother everywhere

- **Download any song to play offline**: Download in a song's menu, Spotify's songs too (through their match on YouTube Music). They stay until you remove them: the cache's cleanup and the phone's own leave them alone.
- **Download a whole list**: albums, playlists and Liked Songs (your whole library of saved songs) have a Download button.
- **Downloads, a page of its own** (in the sidebar; on a phone beside Wrapped on Home): how much is downloaded, Play, Shuffle, Save all as MP3, what's downloading now, and the songs.
- **Save as MP3**: one song from its menu, or every download at once. They go to Music/Liquify (on a phone the shared Music folder, which other music apps read), as VBR V0 MP3s with title, artists, album and cover.
- **A pill above the player bar, on every page**, says what's downloading or being saved and how far it got, with a button to stop; a tap on it opens Downloads.
- **Smoother**: back from the mini player in one frame instead of a stutter (the window no longer rebuilt itself, and changes size and place in one step); pages you've visited open at once; lists slide in without a stall; the sidebar opens and closes without dropping frames.
- **Volume in a narrow window**: the speaker shows its slider in a small bubble while the pointer is on it. The mini player's volume slider is longer, and the mini player button no longer leaves the window when it gets smaller.
- **Windows: the same round corners as on Linux** (36 px, Windows' own were 8).
- **Discord's status keeps up with seeking**: a run of seeks left it showing an old place in the song.
- The scroll bar keeps clear of the window's round corners.

## Frozen 0.4.3 (beta) — No more busy CPU on Windows

- **Windows: a CPU core is no longer kept busy while something animates** (snowfall, the bass visualizer, the glass). The graphics driver waited for each screen refresh by spinning; now Liquify waits for Windows' compositor, which sleeps. Animations still run at the screen's full refresh rate (179 Hz on a 179 Hz screen).
- **Windows: a log file**, `%APPDATA%\liquify\liquify.log` (the run before beside it), for reports.

## Frozen 0.4.2 (beta) — Volume on the mini player

- **The mini player has a volume slider**, with mute beside it, left of the controls.
- **Windows: the mini player really is without Windows' own minimize, maximize and close.** 0.4.1 took them off, but the window style was written again right after (when the mini player goes on top), and they came back; now they stay off until the whole window returns.

## Frozen 0.4.1 (beta) — Updates that install themselves, songs that play

- **Update installs the new version and opens it**, on every platform: the Flatpak as before, the Arch package through pacman (the system asks for your password), Windows by putting the new liquify.exe in place of the old one, Android through its own installer (it asks first).
- **Opening a newer Liquify replaces an older one that's running.** Opening a downloaded liquify.exe (or Liquify after a system update) while the old one sat in the tray used to bring the old one back; now the old one quits and the new one starts.
- **Songs that didn't play now play from the other source**: one Spotify's player can't load plays from YouTube Music in its place, one YouTube Music doesn't have plays on Spotify (also when it's the song you just tapped), and YouTube Music is searched more widely first (the same title and length from any uploader, never a cover, a remix or a sped-up copy). Only a song neither has is skipped, and Liquify says so.
- **Windows: notifications** when a song starts while Liquify isn't in front (Settings → Desktop), with its cover.
- **Windows: the mini player** no longer shows Windows' own minimize, maximize and close over it.
- **Back from the mini player** the window returns where it was (Windows), or whole on the screen the mini player is on (KDE Plasma), instead of on another screen or past the edge.

## Frozen 0.4.0 (beta) — Liquid glass that flows, crossfade, slowed + reverb

- **Glass that flows together and apart**, as Apple's Liquid Glass does: glass close to other glass melts into one body through a neck that thins and parts as they move away. The window's buttons rest as one capsule and part into three drops under the pointer; a message rises out of the player bar as a drop and sinks back into it; menus grow out of a drop where you open them; and at launch the glass settles into place in a fraction of a second. Tabs glide to the one you pick on a soft spring, and their names are clearer (a weight and size that stay crisp on a 1x screen). It's drawn by Liquify's renderer, in the same pass as the glass itself (Linux, Windows, Android).
- **The window**: round corners in step with the sidebar, a glass rim and KDE's own shadow (square and edge to edge when maximized; they no longer turn square after a restore). The minimize, maximize and close buttons are the size of a page's buttons and sit on its title's line (and the full player's). **Minimize works every time on Linux** (Wayland never tells an app it came back, so the second minimize did nothing).
- **Moving the window**: a grab bar along the top, always there, over the full player too (a frosted band with a handle), and the empty parts of a page's title row and of the full player's header move it too.
- **Scrolling on a computer**: a mouse drag no longer scrolls (a touch screen still does), and the scroll bar is a glass capsule that shows while you scroll or point at it, instead of a line with a grey track and arrows.
- **The mini player** has a cleaner layout (the cover, the song, its progress and the controls in the middle; the window's two buttons in a capsule of their own) and **stays in front of other windows** on KDE Plasma too.
- The snow on the player bar is drawn crisply (it looked pixelated).
- **Crossfade** (*Settings → Playback*): songs blend into each other over 1–12 s, like a DJ mixing them: the next song comes in as this one goes out, sample by sample, keeping the loudness even. For songs Liquify plays itself (YouTube Music, your files).
- **Slowed + reverb** (*Settings → Sound*): songs play slower and lower together, as a record played slow, in a reverb of their own that keeps the voice in front. Tuned for Iraqi songs (0.865×, 30 %, a 3 s tail); speed, amount, tail, pre-delay and the reverb's low and high cuts can be changed, and Reset brings the tuning back. The progress bar keeps the song's own time.
- **Reverb on phones and Windows** too (Room, Hall, Arena), from Liquify's own reverb.
- **Artists' names open their page**: in the player bar, the mini player, Now Playing and song rows (a computer; on a phone, in Now Playing). A song that doesn't say which artist it is (your files, songs from elsewhere) finds them on YouTube Music. *Go to artist* in a song's menu no longer opens an empty page for those.
- **Fixed**: songs YouTube Music has only as someone's upload, named after the duet's other artist, didn't play ("See You Again" by Tyler, The Creator); songs not found before are looked for again. Liked songs looked unliked after restarting Liquify on a phone until Spotify answered (often, with its limits, not at all): their hearts now come from your Liked Songs as last read, kept up to date by your own likes.
- **Discord shows what you're playing** (a computer, while Discord is open): "Listening to" the song with its cover, artist, album and a progress bar, as for Spotify, with a button to download Liquify. It goes after a minute paused. *Settings → Playback* turns it off.

## Frozen 0.3.1 (beta) — A liquid mini player, Liquify's own title bar, Windows at home

- **The mini player is only its glass**, floating on the desktop with nothing around it, in front of other windows: what's behind it shows through, softly blurred, with the song's light and the glass's rim and highlights, and it moves wherever you drag it. The blur is the system's: KWin's on Plasma (6.8's new background effect, or the older one), Windows 11's acrylic, Windows 10's blur; elsewhere the glass is tinted instead.
- **Liquify's own title bar** on Linux and Windows: minimize, maximize and close in glass at the top right, the top edge moves the window (twice to maximize), the edges resize it.
- **Windows sets Liquify up like an installed app** the first time it runs: *Play with Liquify* when you right-click music files (several at once play as one list), Liquify in *Open with*, a Start menu entry, a desktop shortcut (once: delete it and it stays deleted), and an entry in *Settings → Apps* whose *Uninstall* removes all of it. For you only, no administrator needed; it keeps its copy in your AppData, so the downloaded file can go.
- **Windows: Sign in with Spotify works.** The button tried to open the sign-in with a Linux tool and then gave up with "liquify-player is missing" (reported from the first real Windows PC). Spotify's page now opens in your default browser (Edge when none is set), and Liquify carries on by itself when you're done.
- **Windows:** *Open folder* opens the folder, problem reports say which Windows it is and open with the right characters, *About* shows the memory in use, files opened with Liquify are found in your library, and a Premium account Spotify won't give its keys to is told the truth (its songs play from YouTube Music there).
- Starting Liquify several times at once (several files opened together) opens one window.
- Signing in to YouTube Music in a browser window copes with browsers that start their window in another process (Edge can), and the window closes once you're signed in.

## Frozen 0.3.0 (beta) — Your YouTube Music, Wrapped, and Windows

- **Sign in to YouTube Music** (*Settings → Account*, or Library → YouTube Music): your playlists, albums, artists and Liked Music are in Library, Home is yours, and a heart on a YouTube Music song likes it on your account too. It's Google's own page; Liquify keeps the sign-in in a private file and no password. Searching and playing stay signed out, so nothing you play is added to your YouTube history. Optional, as before.
- **Wrapped, all year** (the sidebar; on a phone, the button on Home): your minutes, top songs, artists and albums, longest streak, biggest day and minutes by month, for a year, the last 30 days or ever. It counts everything Liquify plays, Spotify's songs included wherever their sound came from, which Spotify's own Wrapped can't see. A play counts from 30 seconds, as on Spotify. It's made on your device from Liquify's history (which now keeps years instead of the last 2,000 plays), and nothing is sent to Spotify. Plays from before this version have estimated times.
- **Liquify for Windows** (first build, 10 and 11): one `liquify.exe`, no browser engine in it. YouTube Music, your files, and your Spotify library played from YouTube Music, with media keys and a tray icon. Tested under Wine only so far, see [docs/WINDOWS.md](docs/WINDOWS.md).
- **The music doesn't stop**:
  - The network going away in the middle of a song cut it short and skipped it, and while one was loading it stopped the music for good. Now a song waits and goes on where it was, the next song already on your device plays meanwhile if there is one, and covers that didn't load come later.
  - When the sound output died (PipeWire restarting, a device going away), Liquify could stay silent until it was restarted, with a core kept busy and the log filling up. It opens the output again by itself.
  - A song whose video was taken down is found again under another one, and a song that can't play at all is skipped instead of stopping the list.
  - At the end of a list the radio is ready before the last song is over, so there's no gap, and Previous goes back through it.
- **Fixed**: changing the queue in a song's last seconds could play the old next song, named after its file; seeking while a song was still downloading could move the next one; a song that ended while another was loading skipped it; songs you play often were dropped from the cache first.
- **Quicker**: the first songs of a list you open are looked up before you tap one (~0.5 s less, mostly felt on phones), two quick Nexts don't wait, and a computer keeps 1 GB of songs (400 MB before).
- Addresses, which can hold your IP, no longer get into problem reports.

## Frozen 0.2.1 (beta) — Everything from YouTube Music, by default

- **Play everything from YouTube Music is on by default** (*Settings → Playback*): Spotify's songs start faster, its hidden player never runs, and memory and battery use drop. Updating switches it on once, also if it was off in 0.2.0 (where off was the default); switch it off afterwards and it stays off. Spotify doesn't count these plays.
- **Swiping the cover always changes the song** (phone). A song that YouTube Music's web player had to play ignored swipes: its cover flew off and left an empty place for a few seconds. Swipes work there now, with the covers either side ready like everywhere else, and a swipe to a song with the same cover no longer waits for a new one.
- **The "Spotify is busy" and "Offline" messages no longer push the page off the screen** (phone): they float above the player instead of squeezing into the page's title row.

## Frozen 0.2.0 (beta) — YouTube Music, built in

- **Play everything from YouTube Music** (*Settings → Playback*): Spotify's songs too. Your playlists, likes, covers and queue stay Spotify's; the sound comes from YouTube Music, on Liquify's own engine, gapless, with the equaliser and Smart Shuffle. Each song is found once by title, artist and length (119 of 120 songs of a real library) and remembered. Spotify's hidden player never starts, which saves about 510 MB and 5 % of a core on a computer while music plays. Switched on in the middle of a song, it goes on from the same place. A song YouTube Music doesn't have is played by Spotify's player, then your list goes on. Spotify doesn't count these plays.
- **Two ways to sign in on the phone, side by side**: *Sign in with Spotify* on Spotify's page inside Liquify, or *Scan the code on your computer*, now with a scanner built into Liquify (the code goes straight from the camera to Liquify; before, it took the phone's camera app and a browser page). The camera is asked for only there.
- **Signing in is quicker and signing out is complete**: you're in as soon as Spotify says so (~1 s after *Continue*, ~12 s before), and the player gets ready behind it. Signing out left the account showing, with no *Sign in* button until Liquify was restarted. Home switches to Spotify once you sign in.
- **Spotify songs start sooner**: a list starts through Spotify's player's own interface (~2 s on a running player, ~3 s before), with the old way as the fallback. A song Spotify's player calls by a shorter name ("Bumble Bee" for "Bumble Bee - Remix") no longer counts as one that never started, which started it over and over.
- **Full graphics memory no longer closes Liquify** (a local AI model or a game can hold all of it): the next frame waits until there's room, and the music plays on.
- **Liquify is back as a Flatpak**, so the one-line install works again; the Android app is a release build now, not a debuggable one.
- **YouTube Music is a second source, no account needed.** A switch at the top of Home and Search picks *Spotify* or *YouTube Music*. YouTube Music's Home has radio from the song you played last, its own shelves, new releases and top artists (shown at once from your last visit while it refreshes); Search has a Top result, songs, artists, albums and playlists; albums, playlists (all of them, page by page) and artists open in Liquify. Without a Spotify account, Liquify starts on YouTube Music.
- **Its songs play natively**, on Liquify's own audio engine like your local files: no web page runs for them. A song starts as soon as its first part is in (~0.1 s when Liquify looked its audio up ahead, ~0.3–1 s otherwise) and the rest arrives while it plays; the next song is fetched ahead so Next is instant and songs follow each other gaplessly. Played songs stay on your device (up to 400 MB, the least recently played go first) and play offline; offline, a song not on the device is skipped for the next one that is. When a list ends, YouTube Music's radio goes on.
- **Save YouTube Music songs with the heart**: they go to *Liked songs* (YouTube Music), kept in Liquify, on Home and in Library → Playlists.
- **Lyrics from YouTube Music too** (Musixmatch's, timed): for its songs first, and for Spotify and local songs whenever LRCLIB has no timed lyrics, which brings timed lyrics to many Arabic songs. Right-to-left lyrics are aligned to the right.
- **Songs Spotify keeps from your country now play natively from YouTube Music**, found in ~0.5 s by title, artist and length (YouTube Music's web player is the fallback). And when Spotify's own player can't start a song even after starting afresh, it plays from YouTube Music instead of stopping.
- **Reliability**: a song file that won't open is fetched again once (YouTube Music) or skipped (local files) instead of stopping the music; YouTube Music's answers are compressed (13× smaller) and asked again once after a network hiccup; pause and play while a song is still loading are kept.
- **The song you played last is back when Liquify starts** (YouTube Music or local music, paused where you left it, with its list); Play goes on from there.
- **Quick to come back to**: Home (YouTube Music) and searches are reused for a few minutes, and pages you just saw open again at once; parsed pages are kept small (a YouTube Music page read in full takes ~14× its size in memory: ~45 MB less after browsing).
- **Holds up when things change**: an audio address looked up on another network (Wi-Fi ↔ mobile data, a VPN) is asked for again instead of failing; if YouTube Music ever refuses Liquify's web app version, Liquify switches to the one YouTube publishes; a stale anonymous session is renewed.
- Long section titles end in "…" instead of widening the page past a phone's screen.

## Frozen 0.1.1 (beta) — Songs from anywhere, sign-in that holds

- **Songs Spotify keeps from your country play anyway, the legitimate way.** Tap one and Liquify looks for the same recording (same ISRC) on another Spotify release that is available where you are (a single, a deluxe edition, a compilation, another country's version), then for your own copy in Local Music, and then, with *Settings → Playback → Songs Spotify doesn't have here* on, plays it from YouTube Music's own player inside Liquify (signed out). Your list goes on, on Spotify, when it ends. Nothing fakes your country.
- **YouTube Music without ads**: its ad slots are taken out before YouTube's player reads them, and an ad that still comes is muted and skipped (*Block YouTube Music's ads*, on by default; against YouTube's terms). Off, ads play and Skip is pressed as soon as YouTube offers it.
- **Faster to find, and found once**: Spotify's catalogue, your Local Music, Spotify's search and YouTube Music are all asked at the same time; once YouTube Music has it, Spotify gets 1.5 s more and YouTube Music plays (Spotify's answer is still remembered). Answers and YouTube's exact video are remembered between runs. Measured on the phone: a first tap 11 s → 4.4 s; afterwards about 2 s.
- **Next and Previous work around them**: Liquify keeps the whole list, so Next from a song before one plays it in its place, Previous goes back to it (shuffle or not), and when Spotify's own player would skip it, Liquify plays it instead. Next/Previous show the next song at once.
- **Songs start cleanly**: a song opened on its own in Spotify's player (search results, a song from a list without one of Spotify's own) jumped back to 0:00 half a second in, and sometimes played a moment of the previous song first: Spotify loads such a song by itself, and Liquify's press of Play loaded it a second time. Liquify now lets Spotify's own start happen. A start that hasn't played after 4 s is pressed again, and only after 8 s is Spotify's player started afresh; a song you pick starts at its beginning.
- **Nothing waits long**: every wait for an answer is now a few seconds (YouTube Music 5–8 s, Spotify's search 5 s, a stuck start noticed in 4 s), and on the phone Spotify's player rests only after 30 minutes without music, so a song rarely waits for its ~5 s boot.
- **Swiping Liquify away stops it altogether**: the music, both players, the notification and the Magic Capsule.
- **Snow, finer**: falling in depth, with real six-armed crystals turning as they fall, soft flakes, out-of-focus flakes up close and a wind that comes in gusts, now at 60 frames a second. It still settles 20 s after your last touch. To pay for it, the parts of Home that don't move (its sections, the Christmas lights, the snow on the player bar) are kept as ready layers instead of being redrawn with every flake: measured on the phone, snow at 60 fps costs 27 % of a core (52 % before), and 0.4 % once it has settled.
- **Lighter when nobody's looking**: the snow settles 20 s after the last touch and falls again with the next one, and draws 24 (phone) or 30 (computer) frames a second. Measured on the phone with Liquify open and untouched: 15.9 % of a core → 0.3 %.
- Spotify's search right after Liquify starts no longer comes back empty (its page answered before its results were drawn).
- **Those songs show up in search** (Liquify remembers the ones it has seen in lists you opened; Spotify's search leaves them out for your country), with a globe mark, and you can like them and add them to playlists.
- **Songs start quickly again after a while.** On the phone, Spotify's player only got ready ahead of play when Liquify started, so after it rested (5 minutes idle) the next song could take half a minute. It now gets ready as soon as you come back to Liquify or touch it, on the computer as soon as the window gets the focus or a click.
- **Sign-in holds up better**: a quiet sign-in at start can't hang for minutes and gives way when you press Sign in; a network hiccup or a busy moment at Spotify while finishing the sign-in or renewing it is tried again instead of signing you out; a failed sign-in says what happened and offers another way in; Liquify no longer asks you to sign in again after you signed out on purpose. On the phone, Spotify's sign-in page has a loading bar and a Retry button when it can't load, and comes up by itself if it stalls.
- **The song you last played is there when Liquify starts** (paused, from Spotify's own player): one tap plays on.
- Liked Songs has a heart on its cover; Spotify's own playlists say "Spotify" as their owner.
- On the phone, Spotify's player gets ready 2 s sooner after Liquify opens; "Open in Spotify web" works there too; coming back to Liquify no longer brings the keyboard up by itself.
- YouTube Music keeps playing with Liquify in the background and is driven from the lock screen and the media card like any song.

## 6.0.1 — Light when idle, quick to start

- **Your Spotify profile picture** next to your name, in the sidebar and in Settings → Account.
- **The first song starts sooner**: Spotify's player starts as soon as you're at Liquify (window in front, or the pointer over it), instead of when you press play. Measured live: ~11 s for a first song before, ~3.5 s with the player already up (the rest is Spotify loading the song).
- **A loading spinner** on the play button and on the song's row while a song is on its way.

- **Spotify's player gives its memory back when nothing plays.** After 5 minutes without playback (Settings → Spotify, *Stop Spotify's player when idle*) it stops, and its ~400–600 MB go back to the system. Press play and it picks up the same song where you left it; a seek in the meantime is kept too. When you come back to Liquify (its window gets the focus or the pointer), it gets ready in the background, so play starts at once; from a media key alone it takes ~10 s. (Before, play after that stop could do nothing or start another song.)
- **Spotify's player is lighter while it runs**: no graphics driver or GPU work in it (painted in software, nothing is on screen), one paint thread, and for Premium accounts no pictures in its hidden page (Liquify draws its own artwork).
- **No second "Chromium" player** in your desktop's media controls next to Liquify's own.
- Covers kept in memory are capped by size, and let go when the window goes to the tray.
- **The first Spotify song after the player starts is the one you picked**: a start right as Spotify's player came up could be undone by its session restore, which then played your previous song instead. It now waits for that restore.
- **Pause sticks while a song is still loading**: Spotify could carry out the play a few seconds later anyway. Pause also shows at once.

## 6.0 — Liquify

- **Riffle is now Liquify**, with a new icon. Updating moves your settings, library, Spotify sign-in and caches over by itself; the Arch package `liquify` replaces `riffle`.
- **Spotify Premium plays even when Spotify won't give third-party players its keys.** Spotify stopped doing so for newer accounts (every song was "not available"). Liquify asks once as Premium connects and, if refused, plays through Spotify's own player (no ads) before you ever see an error. Accounts that still get keys play natively as before.
- **Your plan follows Spotify**: an upgrade to Premium (or back to Free) is noticed at startup, and *Re-check plan* asks Spotify itself instead of a saved answer.
- **Ads no longer stall** when Spotify's player misses the end of one: Liquify nudges it on by itself.
- **The volume is right from the start**: Spotify's player starts at the slider's level (it could play quieter until the slider was moved).
- **The player bar sits fully in the window** before the first song too.
- **Settings → About → Save log** writes a problem report (without your password or username) to send with a bug report.
- Play/Pause, Next and Previous in Liquify's menu in your launcher or taskbar.

## 5.7.1 — Sign in from your browser

- **Sign in with Spotify opens your own browser.** In Riffle's sign-in window, Spotify's reCAPTCHA wouldn't let some people through. Your browser passes it, and is often signed in to Spotify already. Riffle picks up the sign-in by itself when you're done.
- **Spotify Free**: the player Free plays through keeps its own Spotify login, so right after the browser it asks you to sign in once more in Riffle's window. That window now presents itself as the Chromium it is (with WebGL and the usual plugins), which reCAPTCHA accepts more readily. Settings → Account → *Sign in to the player* opens it any time.
- A Spotify page left open from an earlier sign-in can no longer break the current one.

## 5.7 — Everywhere

- **Runs on every Linux distribution** as a Flatpak, installed with one command (`install.sh`).
- **Tells you when there's an update**: a toast with *Update* (one click downloads, installs and restarts Riffle), and Settings → About → Updates. Checked quietly about once a day; switch it off there.
- **Jelly slider bars**: dragged past either end, the whole bar stretches like a rubber band and thins, then snaps back with a wobble; the fill chases the thumb on a spring; the bar swells under your finger with a bounce.
- Buttons, icons and cards no longer lean toward the pointer.
- Widevine is unpacked by Riffle itself (no `bsdtar` needed); the tray, notifications and media controls use the Flatpak's name; a second launch raises the running Riffle inside the sandbox too.

## 5.6 — Liquid, sharp and honest

- **Songs that aren't available in your country** are dimmed and skipped instead of looking playable and never starting. Spotify's country rules are read properly now, and a song Spotify plays through a *relinked* version for your country counts as playable (and starts at once).
- **Notifications** show the song that just started, not the one before (and use its own cover).
- **The volume slider reaches 100 %**: the thumb's whole travel is 0–100 %, grabbing it doesn't make it jump, and nothing rounds 99.99 down to 99.
- **Sharper artwork everywhere**: every picture is fetched at least as large as it's drawn; the player bar gets its own crisp copy.
- **Jelly slider thumbs**: the thumb lifts into a glass lens, stretches with your drag and wobbles back. **Switches** stretch toward where they're going. Selection lenses thin like a drop as they travel; pages settle in on a spring; menus cascade in.
- **The play button's triangle is optically centred.**
- Re-check plan no longer stops Spotify's player.

## 5.5 — One sign-in

- **One "Sign in with Spotify"**: Spotify's own sign-in page in a small window of Riffle's covers your library, Premium *and* Free playback. With a saved session it signs in without showing anything.
- **Heals itself** when Spotify ends the saved login: it signs in again quietly, without clearing your cached library.
- Spotify's built-in player no longer loses its sign-in when Riffle quits (it now shuts down cleanly).
- **Play plays in order, Shuffle shuffles** — every time. The buttons show a spinner while a list starts and pop when the music does.
- The blurred artwork background lost the hard line across its middle and the seam beside the sidebar; it's smoother, with no banding.

## 5.4 — Lighter and faster

- Resizing the window is smooth (nine-sliced shadows), icons are tinted while drawn, textures are reused, memory goes back to the system when things settle: RAM while playing went from ~180 to ~130 MB, CPU from 3.4 to ~1.5 %.
- Songs roll to the next title the way you skipped, the cover slides in, liking a song throws sparks.

## 5.3 — Spotify Free that keeps playing

- Fixed playback freezing at an ad; the ad blocker swaps an ad's audio for silence (the uBlock Origin method) so a break is over in ~2 s.
- Playlist Play/Shuffle start at a row (exact, instant); shuffle and repeat stick; starts are ~3× faster.

## 5.2 — Effects and search

- Bass boost, 7-band equaliser, stereo width and reverb (a PipeWire filter chain).
- Search on Spotify Free reads Spotify's own search page (no more "Spotify is busy").
- Shuffle and repeat on Free, sharper artwork, softer glass light.

## 5.1 — Liquid Glass

- The interface rebuilt in liquid glass: refraction, frost, rim light and specular, drawn by Riffle's own renderer (ported from Glass-HQ's liquid-glass, MIT).
- Every control answers the first click.

## 5.0 — Spotify Free, full songs

- Spotify Free plays full songs inside Riffle through Spotify's own web player, hidden and built in.

## 4.0 — Instant playlists

- Playlists open instantly from disk and keep Spotify's exact order; Liked Songs newest first; library edits are queued and retried.

## 3.x — Native

- Rewritten as a native Rust + Slint app (no browser engine in the UI); browsing through Spotify's own client protocol instead of the rate-limited Web API.

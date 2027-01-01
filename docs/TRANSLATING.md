# Liquify in your language

Every text of the app is in one file per language: [`lang/ar.po`](../lang/ar.po) is Arabic's. The format is the one translation programs know, such as [Poedit](https://poedit.net); a plain text editor works too.

## Try it without building anything

1. Copy `lang/ar.po`, give it your language's code as its name (`fr.po`, `de.po`, `ku.po`), and put it here:
   - Linux: `~/.config/liquify/languages/`
   - Flatpak: `~/.var/app/io.github.Abbas_AG.Riffle/config/liquify/languages/`
   - Windows: `%APPDATA%\liquify\languages\`
2. Change the texts in quotes after `msgstr`.
3. Choose it in Liquify under *Settings → Desktop → Language* and restart.

A file there is used before the one that comes with Liquify, so you can also correct a language this way. What has no translation yet stays English.

## What to keep in mind

- **`{}` is a place for a name or a number.** Each one has to stay. If your language wants them in another order, number them: `{1} by {0}`.
- **Keep spaces at the start or end**: that text is joined to another one.
- **Names stay as they are**: Liquify, Spotify, Jam, Premium.
- **Texts with a number** have as many forms as your language needs (`msgstr[0]`, `msgstr[1]`…), in the order [gettext](https://www.gnu.org/software/gettext/manual/html_node/Plural-forms.html) uses for it.
- Buttons have little room: short is better than complete.

## Send it

Open a pull request with the file in `lang/`, or attach it to an [issue](https://github.com/Abbas-AG/liquify/issues).

With the source at hand, `dev/lang.py new fr` starts a file with every text in it, and `dev/lang.py` adds what's new to all of them after a change in the app. To ship a language, add its line to `BUNDLED` in [`src/core/lang.rs`](../src/core/lang.rs).

## Written from the right

Arabic, Hebrew, Persian, Urdu and others mirror the whole window by themselves: nothing in the interface's files says left or right for them. What keeps its direction (a player's buttons, the time line, the equaliser) sits inside an `Ltr`. How it works is in [`vendor/LIQUIFY-SLINT-PATCH.md`](../vendor/LIQUIFY-SLINT-PATCH.md).

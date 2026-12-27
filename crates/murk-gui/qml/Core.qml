pragma Singleton
import QtQuick
import Murk

// App-wide state: the Rust controller plus parsed views of its JSON properties.
QtObject {
    id: core

    readonly property Controller ctl: Controller {}

    readonly property var buffers: JSON.parse(ctl.buffers || "[]")
    readonly property var nicks: JSON.parse(ctl.nicks || "[]")
    readonly property var settings: ctl.settings ? JSON.parse(ctl.settings) : ({})
    readonly property var emoji: JSON.parse(ctl.emojiCatalog())
    readonly property var quickReactions: JSON.parse(ctl.quickReactions())
    // Re-read once the controller has started, so script commands are included.
    readonly property var commands: { ctl.ready; return JSON.parse(ctl.commands()) }

    // A reply being composed: {msgid, sender, text}, or null.
    property var replyTo: null
    // Mentions that arrived since the mentions panel was last opened.
    property int unseenMentions: 0

    // Anyone can ask for a profile card; Main shows it.
    signal profileRequested(string nick, string color, real x, real y)
    // Images and video open in the in-app viewer; Main shows it. kind: "image" or "movie".
    signal mediaRequested(string url, string kind, string image)

    readonly property var imagePattern: /\.(png|jpe?g|gif|webp|avif|bmp)(\?|#|$)/i
    readonly property var moviePattern: /\.(mp4|m4v|webm|mov|mkv)(\?|#|$)/i

    // Every link click goes through here. Images and video stay in Murk, in the
    // viewer; anything else opens with whatever the system uses for it.
    function openLink(url) {
        const p = previewCache[url]
        const known = p && p !== "pending"
        if (known && p.unshown)
            return Qt.openUrlExternally(url)
        if (known && p.kind === "image")
            return mediaRequested(url, "image", p.image || url)
        if (known && p.kind === "movie")
            return mediaRequested(url, "movie", "")
        if (!known && imagePattern.test(url))
            return mediaRequested(url, "image", url)
        if (!known && moviePattern.test(url))
            return mediaRequested(url, "movie", "")
        Qt.openUrlExternally(url)
    }

    // Rich text from Rust carries placeholder colors: links get the theme's accent, and
    // covered spoilers one that hides them.
    function themed(html) {
        return html ? html.replace(/#0a0b0c/g, Theme.accent).replace(/#0a0b0d/g, Theme.faint) : ""
    }

    function set(key, value) {
        ctl.setSetting(key, JSON.stringify(value))
    }

    // What a link leads to, for where its picture cannot be shown.
    function linkName(url) {
        const path = url.replace(/[?#].*$/, "").replace(/^[a-z]+:\/\/[^\/]*/i, "")
        const last = path.split("/").filter(s => s.length).pop() || ""
        try {
            return decodeURIComponent(last)
        } catch (e) {
            return last
        }
    }
    function linkHost(url) {
        return url.replace(/^[a-z]+:\/\//i, "").replace(/[\/?#].*$/, "").replace(/^.*@/, "")
    }

    // The first two links in a message, for preview cards.
    function links(text) {
        return JSON.parse(ctl.links(text))
    }

    // Previews by URL: undefined while unknown, "pending" while fetching, then the card or null.
    property var previewCache: ({})
    property int previewTick: 0

    function preview(url) {
        const p = previewCache[url]
        if (p === undefined) {
            previewCache[url] = "pending"
            ctl.requestPreview(url)
            return refetched[url] || null
        }
        return p === "pending" ? refetched[url] || null : p
    }

    // The picture of a preview could not be read. The cache may have dropped it since,
    // so it is fetched again, but only once: it may also be no picture we can show, and
    // is then marked `unshown`. Meanwhile the preview stays without its picture, so that
    // its place in the conversation does not close and open again.
    property var pictureRetried: ({})
    property var refetched: ({})
    function pictureFailed(url) {
        const p = previewCache[url]
        if (!p || p === "pending" || p.unshown)
            return
        const bare = Object.assign({}, p, { image: "", moves: false })
        if (pictureRetried[url]) {
            previewCache[url] = Object.assign(bare, { unshown: true })
        } else {
            pictureRetried[url] = true
            refetched[url] = bare
            delete previewCache[url]
        }
        previewTick++
    }
    function pictureShown(url) {
        delete pictureRetried[url]
    }

    // Whether the picture at `url` is an animated GIF to be played.
    function moves(url) {
        const p = previewCache[url]
        return !!p && p !== "pending" && p.moves === true
    }

    // Asked again whenever Murk comes back to the front, where a change would show.
    property bool reduceMotion: ctl.reduceMotion()
    readonly property Connections _motion: Connections {
        target: Qt.application
        function onStateChanged() { core.reduceMotion = core.ctl.reduceMotion() }
    }

    readonly property Connections _previews: Connections {
        target: core.ctl
        function onPreviewReady(url, preview) {
            const before = core.refetched[url]
            delete core.refetched[url]
            // Nothing is there any more, though there was.
            core.previewCache[url] = JSON.parse(preview)
                || (before ? Object.assign(before, { unshown: true }) : null)
            core.previewTick++
        }
    }
}

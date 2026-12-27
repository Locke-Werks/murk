import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import Murk

Item {
    id: root
    property alias composer: composer
    readonly property bool atNewest: list.stick
    property bool showNicks: true
    signal pickReaction(string msgid, Item anchor)
    signal celebrate()
    // Where the unread divider sits in the model, and its digest, for the jump pill.
    property int unreadIndex: -1
    property string unreadDigest: ""

    function scrollToEnd() {
        list.stick = true
        list.positionViewAtEnd()
    }

    // The line at the top of the view while lines above it come or go.
    property int placeIndex: -1

    // Lines came (or went, if `n` is negative) at `at`: what is remembered by index
    // moves along.
    function shift(at, n) {
        const moved = i => i < at ? i : Math.max(at, i + n)
        if (root.unreadIndex >= 0)
            root.unreadIndex = root.unreadIndex < -n ? -1 : moved(root.unreadIndex)
        if (root.placeIndex >= 0)
            root.placeIndex = moved(root.placeIndex)
        if (list.selA && list.selB) {
            if (Math.min(list.selA.index, list.selB.index) < -n) {
                list.clearSelection()
            } else {
                list.selA = { index: moved(list.selA.index), pos: list.selA.pos }
                list.selB = { index: moved(list.selB.index), pos: list.selB.pos }
            }
        }
    }

    // Change the model without moving what is being read.
    function keepPlace(change) {
        if (list.stick) {
            wheel.glide.stop()
            change()
            list.positionViewAtEnd()
            settle.restart()
            return
        }
        const top = topRow()
        const item = top >= 0 ? list.itemAtIndex(top) : null
        const offset = item ? item.y + item.height - list.contentY : 0
        wheel.glide.stop()
        root.placeIndex = top
        change()
        if (root.placeIndex >= 0) {
            list.positionViewAtIndex(root.placeIndex, ListView.Beginning)
            list.forceLayout()
            // By its lower edge: the day and the name above its text may go, and it
            // takes its new height only when the next frame is laid out.
            held.hold(list.itemAtIndex(root.placeIndex), true, offset)
            held.apply()
            resting.restart()
        }
        root.placeIndex = -1
    }

    // The first row in view. Folded lines have no height, and there is a margin above
    // the first one.
    function topRow() {
        let top = -1
        for (let y = 1; y < list.height && top < 0; y += 8)
            top = list.indexAt(10, list.contentY + y)
        return top
    }

    // Keeps one edge of a row where it is in the view while rows above it change
    // height, such as when a picture there arrives.
    Connections {
        id: held
        property bool lower: false
        property real offset: 0
        property bool applying: false
        target: null
        function hold(item, byLower, at) {
            target = item
            lower = byLower
            offset = at
        }
        function apply() {
            if (!target)
                return
            applying = true
            list.contentY = target.y + (lower ? target.height : 0) - offset
            applying = false
            Qt.callLater(refill)
        }
        // Rows change in the middle of the list's own layout, where a move does not
        // make it create the rows that came into view. A move of its own does.
        function refill() {
            const at = list.contentY
            applying = true
            list.contentY = at + 1
            list.contentY = at
            applying = false
        }
        function onHeightChanged() { apply() }
        function onYChanged() { apply() }
    }
    // Once the view has come to rest away from the end, hold the first row in it.
    Timer {
        id: resting
        interval: 100
        onTriggered: {
            const item = list.stick || list.moving ? null : list.itemAtIndex(root.topRow())
            held.hold(item, false, item ? item.y - list.contentY : 0)
        }
    }

    Connections {
        target: Core.ctl
        function onLinesReset(lines) {
            list.clearSelection()
            held.target = null
            model.clear()
            root.unreadIndex = -1
            root.unreadDigest = ""
            for (const l of JSON.parse(lines)) {
                if (l.unread) {
                    root.unreadIndex = model.count
                    root.unreadDigest = l.digest
                }
                model.append({ j: JSON.stringify(l) })
            }
            root.scrollToEnd()
            // Delegates settle their heights over a frame; pin to the end once more.
            settle.restart()
        }
        function onLinesAppended(lines) {
            const atEnd = list.stick
            let party = false
            for (const l of JSON.parse(lines)) {
                model.append({ j: JSON.stringify(l) })
                if (l.celebrate)
                    party = true
            }
            if (atEnd)
                list.positionViewAtEnd()
            else
                list.missed += 1
            if (party)
                root.celebrate()
        }
        function onLinesMoved(dropped, inserted, changed) {
            // Rows that go far above move nothing; past the limit that is every message,
            // and must not interrupt somebody scrolling.
            const unseen = inserted === "[]" && !list.itemAtIndex(dropped - 1)
            const run = unseen ? change => change() : root.keepPlace
            run(function () {
                if (dropped > 0) {
                    root.shift(0, -dropped)
                    model.remove(0, dropped)
                }
                for (const [at, lines] of JSON.parse(inserted)) {
                    root.shift(at, lines.length)
                    model.insert(at, lines.map(l => ({ j: JSON.stringify(l) })))
                    const i = lines.findIndex(l => l.unread)
                    if (i >= 0) {
                        root.unreadIndex = at + i
                        root.unreadDigest = lines[i].digest
                    }
                }
                for (const [i, line] of JSON.parse(changed))
                    onLineChanged(i, JSON.stringify(line))
            })
        }
        function onLineChanged(index, line) {
            if (index < 0 || index >= model.count)
                return
            // A spoiler that was clicked stays open when the line gets a reaction.
            if (JSON.parse(model.get(index).j).revealed)
                line = JSON.stringify(Object.assign(JSON.parse(line), { revealed: true }))
            model.set(index, { j: line })
            // The divider can move when older messages arrive.
            if (root.unreadIndex >= 0) {
                const l = JSON.parse(line)
                if (l.unread) {
                    root.unreadIndex = index
                    root.unreadDigest = l.digest
                } else if (root.unreadIndex === index) {
                    root.unreadIndex = -1
                }
            }
        }
    }

    Timer { id: settle; interval: 30; onTriggered: if (list.stick) list.positionViewAtEnd() }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // Header.
        Item {
            Layout.fillWidth: true
            Layout.preferredHeight: 64
            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 24
                anchors.rightMargin: 16
                spacing: 12
                Text {
                    text: Core.ctl.kind === "channel" ? "#" : Core.ctl.kind === "query" ? "@" : "◉"
                    color: Theme.accent
                    font.family: Theme.monoFont
                    font.pixelSize: 22
                    font.weight: Font.Bold
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 1
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10
                        Text {
                            text: Core.ctl.kind === "channel" ? Core.ctl.title.replace(/^#/, "") : Core.ctl.title
                            color: Theme.text
                            font.family: Theme.displayFont
                            font.pixelSize: 18
                            font.weight: Font.DemiBold
                        }
                        Rectangle {
                            visible: Core.ctl.modes.length > 0
                            implicitWidth: modesText.implicitWidth + 12
                            implicitHeight: 18
                            radius: 5
                            color: Theme.alpha(Theme.text, 0.07)
                            Text { id: modesText; anchors.centerIn: parent; text: Core.ctl.modes; color: Theme.faint; font.family: Theme.monoFont; font.pixelSize: 11 }
                        }
                        Text {
                            visible: Core.ctl.kind === "channel"
                            text: Core.nicks.length + (Core.nicks.length === 1 ? " member" : " members")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: 12
                        }
                        Item { Layout.fillWidth: true }
                    }
                    Text {
                        Layout.fillWidth: true
                        visible: text.length > 0
                        text: Core.themed(Core.ctl.topic)
                        textFormat: Text.RichText
                        color: Theme.sub
                        font.family: Theme.uiFont
                        font.pixelSize: 13
                        elide: Text.ElideRight
                        maximumLineCount: 1
                        onLinkActivated: function (link) { Core.openLink(link) }
                        HoverHandler { id: topicHover }
                        ToolTip.visible: topicHover.hovered && truncated
                        ToolTip.text: text
                        ToolTip.delay: 600
                    }
                }
                IconButton {
                    visible: Core.ctl.kind === "channel"
                    glyph: "☷"
                    tip: root.showNicks ? "Hide members" : "Show members"
                    active: root.showNicks
                    onClicked: root.showNicks = !root.showNicks
                }
            }
            Rectangle { anchors.bottom: parent.bottom; width: parent.width; height: 1; color: Theme.line }
        }

        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true

            ListView {
                id: list
                anchors.fill: parent
                clip: true
                model: ListModel { id: model }
                topMargin: 10
                // A short conversation stands at the bottom. As a binding this would
                // depend on itself: the margin makes the list create rows, and those
                // change its content height.
                property bool aligning: false
                function align() {
                    if (aligning) {
                        Qt.callLater(align)
                        return
                    }
                    aligning = true
                    topMargin = Math.max(10, height - contentHeight - bottomMargin)
                    aligning = false
                }
                onHeightChanged: align()
                bottomMargin: 10
                boundsBehavior: Flickable.StopAtBounds
                reuseItems: true
                cacheBuffer: 1200
                // Follow new lines until the user scrolls up.
                property bool stick: true
                property int missed: 0
                // Wheel scrolling moves contentY directly, so the flick signals that
                // normally decide `stick` never fire; this does it instead.
                SmoothWheel {
                    id: wheel
                    flick: list
                    // A page can fold to a few rows, which leave nothing to scroll.
                    onPushed: function (up) { if (up) Core.ctl.loadOlder() }
                    onScrolled: function (atEnd) {
                        list.stick = atEnd
                        if (atEnd)
                            list.missed = 0
                    }
                }
                onMovementEnded: { stick = atYEnd; if (stick) missed = 0; resting.restart() }
                onContentYChanged: {
                    if (held.applying)
                        return
                    held.target = null
                    resting.restart()
                }
                // Previews and reactions grow lines after they land; stay pinned while that happens.
                onContentHeightChanged: {
                    align()
                    if (stick && !moving)
                        Qt.callLater(positionViewAtEnd)
                }
                // It shrinks once a short conversation fills the view, after the above.
                onTopMarginChanged: if (stick && !moving) settle.restart()
                // While lines are put in above, the end is only passed by.
                onAtYEndChanged: if (atYEnd && root.placeIndex < 0 && !held.applying) { stick = true; missed = 0 }
                function wantOlder() {
                    if (atYBeginning && count > 0 && !stick)
                        Qt.callLater(Core.ctl.loadOlder)
                }
                onAtYBeginningChanged: wantOlder()
                // One movement from the end to the top gets there before `stick` is off.
                onStickChanged: {
                    if (stick)
                        held.target = null
                    else
                        resting.restart()
                    wantOlder()
                }
                ScrollBar.vertical: ScrollBar {
                    policy: ScrollBar.AsNeeded
                    width: 8
                    // Dragging it is no movement of the list either.
                    onPositionChanged: if (pressed) list.stick = list.atYEnd
                }

                function page(dir) {
                    if (dir < 0 && contentHeight <= height) {
                        Core.ctl.loadOlder()
                        return
                    }
                    contentY = Math.max(originY - topMargin, Math.min(contentY + dir * height * 0.85, originY + contentHeight - height + bottomMargin))
                    stick = atYEnd
                }
                function typeInto(s) { composer.insert(s) }
                function mention(nick) {
                    composer.insert(nick + ": ")
                }
                function pickReaction(msgid, anchor) { root.pickReaction(msgid, anchor) }
                function replyTo(d) {
                    Core.replyTo = { msgid: d.msgid, sender: d.sender, text: d.spoiler ? d.spoiler.concealed : d.plain }
                    composer.focusInput()
                }
                // Show the spoilers of a line, until the conversation is left.
                function reveal(i) {
                    const d = JSON.parse(model.get(i).j)
                    d.revealed = true
                    model.setProperty(i, "j", JSON.stringify(d))
                }
                function follow(link, i) {
                    if (link === "spoiler:")
                        reveal(i)
                    else
                        Core.openLink(link)
                }

                // Selection that can span lines: anchor and end as {index, pos}.
                // Each delegate reads its own slice through rangeFor().
                property var selA: null
                property var selB: null
                readonly property bool hasSelection: selA !== null && selB !== null
                    && (selA.index !== selB.index || selA.pos !== selB.pos)
                function ordered() {
                    if (!selA || !selB) return null
                    const fwd = selA.index < selB.index || (selA.index === selB.index && selA.pos <= selB.pos)
                    return fwd ? [selA, selB] : [selB, selA]
                }
                // [start, end] for line `i`; end -1 means to the end of the line.
                function rangeFor(i) {
                    const o = ordered()
                    if (!o || !hasSelection || i < o[0].index || i > o[1].index) return null
                    return [i === o[0].index ? o[0].pos : 0, i === o[1].index ? o[1].pos : -1]
                }
                function clearSelection() { selA = null; selB = null }
                // Typing while lines are selected goes to the composer.
                Keys.onPressed: function (e) {
                    if (e.text.length && !(e.modifiers & Qt.ControlModifier)) {
                        typeInto(e.text)
                        composer.focusInput()
                        e.accepted = true
                    }
                }
                function selectionText() {
                    const o = ordered()
                    if (!o || !hasSelection) return ""
                    const out = []
                    for (let i = o[0].index; i <= o[1].index; i++) {
                        const item = itemAtIndex(i)
                        const d = JSON.parse(model.get(i).j)
                        if (item && item.hidden) continue
                        let t = item && item.selectable() ? item.selectedText() : d.plain
                        // Whole lines in a multi-line copy keep who said them.
                        const whole = o[0].index !== o[1].index && (i !== o[0].index || o[0].pos === 0)
                        if (whole && item && item.cozyChat)
                            t = "[" + d.time + "] <" + d.sender + "> " + t
                        if (t.length) out.push(t)
                    }
                    return out.join("\n")
                }

                delegate: MessageDelegate {}
            }

            // Drag selection across lines. Presses that miss message text fall through
            // to whatever is underneath (buttons, chips, media).
            MouseArea {
                id: selector
                anchors.fill: list
                anchors.rightMargin: 10
                acceptedButtons: Qt.LeftButton
                property bool dragging: false
                // Set by a double click so the release that follows keeps the word selected.
                property bool picked: false
                property point last
                // Message text under a point, as {item, edit, pos, local}. `strict` requires
                // the point to be on the text itself; otherwise the line's text is used and
                // positionAt() clamps, which is what extending a drag over gaps wants.
                function hit(x, y, strict) {
                    const cy = Math.max(1, Math.min(height - 1, y))
                    const item = list.itemAt(x, cy + list.contentY)
                    if (!item || !item.selectable) return null
                    const edit = item.selectable(strict ? mapToItem(item, x, cy) : null)
                    if (!edit) return null
                    const p = mapToItem(edit, x, cy)
                    return { item: item, edit: edit, pos: edit.positionAt(p.x, p.y), local: p }
                }
                function extend(x, y) {
                    const h = hit(x, y, false)
                    if (h) list.selB = { index: h.item.index, pos: h.pos }
                }
                onPressed: function (mouse) {
                    const h = hit(mouse.x, mouse.y, true)
                    list.clearSelection()
                    if (!h) {
                        mouse.accepted = false
                        return
                    }
                    dragging = false
                    picked = false
                    last = Qt.point(mouse.x, mouse.y)
                    list.selA = { index: h.item.index, pos: h.pos }
                    list.selB = list.selA
                    list.forceActiveFocus()
                }
                onPositionChanged: function (mouse) {
                    if (!pressed) return
                    if (!dragging && Math.abs(mouse.x - last.x) + Math.abs(mouse.y - last.y) < 4) return
                    dragging = true
                    last = Qt.point(mouse.x, mouse.y)
                    extend(mouse.x, mouse.y)
                }
                onReleased: function (mouse) {
                    if (dragging || picked) return
                    // A plain click: follow a link if it landed on one.
                    const h = hit(mouse.x, mouse.y, true)
                    list.clearSelection()
                    if (h) {
                        const link = h.edit.linkAt(h.local.x, h.local.y)
                        if (link) list.follow(link, h.item.index)
                    }
                }
                onDoubleClicked: function (mouse) {
                    const h = hit(mouse.x, mouse.y, true)
                    if (!h) return
                    picked = true
                    const t = h.edit.getText(0, h.edit.length)
                    let a = h.pos, b = h.pos
                    while (a > 0 && /[\w'-]/.test(t[a - 1])) a--
                    while (b < t.length && /[\w'-]/.test(t[b])) b++
                    list.selA = { index: h.item.index, pos: a }
                    list.selB = { index: h.item.index, pos: b }
                }
                Timer {
                    id: autoScroll
                    interval: 30
                    repeat: true
                    running: selector.pressed && selector.dragging
                             && (selector.last.y < 24 || selector.last.y > selector.height - 24)
                    onTriggered: {
                        const step = selector.last.y < 24 ? -18 : 18
                        list.contentY = Math.max(list.originY - list.topMargin,
                            Math.min(list.contentY + step, list.originY + list.contentHeight - list.height + list.bottomMargin))
                        list.stick = list.atYEnd
                        selector.extend(selector.last.x, selector.last.y)
                    }
                }
            }
            Shortcut {
                sequences: [StandardKey.Copy]
                enabled: list.hasSelection && list.activeFocus
                onActivated: Core.ctl.copyText(list.selectionText())
            }

            // Jump up to where you left off, while that is above the view.
            Rectangle {
                id: unreadPill
                readonly property int firstVisible: list.indexAt(10, list.contentY + 10)
                readonly property bool needed: root.unreadIndex >= 0
                    && (firstVisible === -1 || firstVisible > root.unreadIndex)
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.top: parent.top
                anchors.topMargin: 12
                z: 5
                visible: opacity > 0
                opacity: needed ? 1 : 0
                Behavior on opacity { NumberAnimation { duration: Theme.med } }
                width: pillRow.implicitWidth + 28
                height: 34
                radius: 17
                color: Theme.bad
                Row {
                    id: pillRow
                    anchors.centerIn: parent
                    spacing: 8
                    Text { text: "↑"; color: Theme.bg; font.pixelSize: 14; font.weight: Font.Bold }
                    Text {
                        text: root.unreadDigest.length ? root.unreadDigest : "Jump to unread"
                        color: Theme.bg
                        font.family: Theme.uiFont
                        font.pixelSize: 13
                        font.weight: Font.DemiBold
                    }
                }
                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        list.stick = false
                        list.positionViewAtIndex(root.unreadIndex, ListView.Beginning)
                        root.unreadIndex = -1
                    }
                }
            }

            // Jump back to the newest line.
            Rectangle {
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                anchors.margins: 18
                visible: opacity > 0
                opacity: list.stick ? 0 : 1
                Behavior on opacity { NumberAnimation { duration: Theme.med } }
                width: jumpRow.implicitWidth + 24
                height: 34
                radius: 17
                color: Theme.raised
                border.color: list.missed > 0 ? Theme.accent : Theme.line
                Row {
                    id: jumpRow
                    anchors.centerIn: parent
                    spacing: 6
                    Text {
                        text: list.missed > 0 ? list.missed + " new" : "Jump to present"
                        color: list.missed > 0 ? Theme.accent : Theme.sub
                        font.family: Theme.uiFont
                        font.pixelSize: 12
                        font.weight: Font.DemiBold
                    }
                    Text { text: "↓"; color: Theme.sub; font.pixelSize: 13 }
                }
                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    onClicked: { list.missed = 0; root.scrollToEnd() }
                }
            }
        }

        // Typing indicator.
        Item {
            Layout.fillWidth: true
            Layout.preferredHeight: 20
            Row {
                x: 26
                spacing: 8
                visible: Core.ctl.typing.length > 0
                anchors.verticalCenter: parent.verticalCenter
                Row {
                    spacing: 3
                    anchors.verticalCenter: parent.verticalCenter
                    Repeater {
                        model: 3
                        Rectangle {
                            required property int index
                            width: 5; height: 5; radius: 2.5
                            color: Theme.accent
                            SequentialAnimation on y {
                                loops: Animation.Infinite
                                PauseAnimation { duration: index * 140 }
                                NumberAnimation { from: 0; to: -4; duration: 220; easing.type: Easing.OutQuad }
                                NumberAnimation { from: -4; to: 0; duration: 220; easing.type: Easing.InQuad }
                                PauseAnimation { duration: (2 - index) * 140 + 300 }
                            }
                        }
                    }
                }
                Text {
                    text: Core.ctl.typing
                    color: Theme.sub
                    font.family: Theme.uiFont
                    font.pixelSize: 12
                }
            }
            Text {
                visible: Core.ctl.typing.length === 0 && Core.ctl.status.length > 0
                x: 26
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width - 52
                elide: Text.ElideRight
                text: Core.ctl.status
                color: Theme.hl
                font.family: Theme.uiFont
                font.pixelSize: 12
            }
        }

        Composer {
            id: composer
            Layout.fillWidth: true
            Layout.leftMargin: 18
            Layout.rightMargin: 18
            Layout.bottomMargin: 16
            onSent: root.scrollToEnd()
            onPageUp: list.page(-1)
            onPageDown: list.page(1)
        }
    }
}

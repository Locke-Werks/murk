import QtCore
import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import Murk

// The settings to a file, and from one. What is a secret and what a file may change is
// decided in murk-config; this only shows it and asks. The file may be from anybody, so
// its words are never taken as formatted text.
Flickable {
    id: root
    signal imported()

    // What an export leaves out.
    property var missing: []
    property string saved: ""
    property string unsaved: ""
    // The file that was read: {changes, leftOut}, or null.
    property var found: null
    property string fileName: ""
    property string unread: ""
    // The ids that were agreed to.
    property var agreed: []
    property string done: ""

    readonly property var changes: found ? found.changes : []
    readonly property bool all: changes.length > 0 && agreed.length === changes.length

    contentWidth: width
    contentHeight: page.implicitHeight
    clip: true
    boundsBehavior: Flickable.StopAtBounds
    ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded; width: 8 }
    SmoothWheel { id: wheel; flick: root }
    Keys.onPressed: function (e) {
        if (e.key !== Qt.Key_PageDown && e.key !== Qt.Key_PageUp)
            return
        scrollTo(contentY + (e.key === Qt.Key_PageDown ? 1 : -1) * height * 0.85)
        e.accepted = true
    }

    function scrollTo(y) {
        wheel.glide.stop()
        contentY = Math.max(0, Math.min(y, contentHeight - height))
    }
    // Bring what the keyboard is on into view.
    function reveal(item) {
        const y = item.mapToItem(contentItem, 0, 0).y - 8
        if (y < contentY || item.height + 16 > height)
            scrollTo(y)
        else if (y + item.height + 16 > contentY + height)
            scrollTo(y + item.height + 16 - height)
    }

    function forget() {
        found = null
        agreed = []
    }
    function reset() {
        forget()
        missing = JSON.parse(Core.ctl.exportLeftOut())
        saved = unsaved = unread = done = ""
        contentY = 0
    }
    // The last part of a file's address, for people.
    function nameOf(file) {
        return Core.linkName(file.toString())
    }
    function save(file) {
        const r = JSON.parse(Core.ctl.exportSettings(file))
        saved = r.error ? "" : "Saved as " + nameOf(file) + "."
        unsaved = r.error || ""
        if (r.leftOut)
            missing = r.leftOut
    }
    function read(file) {
        forget()
        done = ""
        const r = JSON.parse(Core.ctl.readSettings(file))
        unread = r.error || ""
        if (r.error)
            return
        fileName = nameOf(file)
        found = r
        arrive.restart()
    }
    function agree(id, yes) {
        const others = agreed.filter(x => x !== id)
        agreed = yes ? others.concat([id]) : others
    }
    function apply() {
        const n = agreed.length
        if (!n)
            return
        unread = Core.ctl.importSettings(JSON.stringify(agreed))
        if (unread.length) {
            reveal(problem)
            return
        }
        done = (n === 1 ? "1 change is made." : n + " changes are made.")
            + " Nothing was connected or disconnected. A network that is connected now keeps its connection and has its new settings from the next start."
        forget()
        missing = JSON.parse(Core.ctl.exportLeftOut())
        imported()
        arrive.restart()
    }
    // Once what is new, or gone, is laid out: to the changes, or to what is said
    // instead of them.
    Timer {
        id: arrive
        interval: 50
        onTriggered: {
            const first = !root.changes.length ? choose
                : everything.visible ? everything : rows.itemAt(0)
            first.forceActiveFocus(Qt.TabFocusReason)
            if (root.found)
                root.scrollTo(incoming.y - 8)
            else if (root.done.length)
                root.reveal(result)
        }
    }

    FileDialog {
        id: saver
        title: "Export settings"
        fileMode: FileDialog.SaveFile
        defaultSuffix: "toml"
        nameFilters: ["Settings files (*.toml)", "All files (*)"]
        currentFolder: StandardPaths.writableLocation(StandardPaths.DocumentsLocation)
        selectedFile: currentFolder + "/Murk settings.toml"
        onAccepted: root.save(selectedFile)
    }
    FileDialog {
        id: opener
        title: "Import settings"
        fileMode: FileDialog.OpenFile
        nameFilters: ["Settings files (*.toml)", "All files (*)"]
        currentFolder: StandardPaths.writableLocation(StandardPaths.DocumentsLocation)
        onAccepted: root.read(selectedFile)
    }

    component Heading: Text {
        Layout.fillWidth: true
        color: Theme.text
        textFormat: Text.PlainText
        font.family: Theme.displayFont
        font.pixelSize: 18
        font.weight: Font.DemiBold
        wrapMode: Text.Wrap
        Accessible.role: Accessible.Heading
        Accessible.name: text
    }
    component Said: Text {
        Layout.fillWidth: true
        color: Theme.sub
        textFormat: Text.PlainText
        font.family: Theme.uiFont
        font.pixelSize: 13
        wrapMode: Text.Wrap
    }
    component Listed: Column {
        id: listed
        property var lines: []
        Layout.fillWidth: true
        spacing: 4
        Repeater {
            model: listed.lines
            Item {
                id: entry
                required property string modelData
                width: listed.width
                height: what.implicitHeight
                Rectangle { x: 2; y: 7; width: 5; height: 5; radius: 3; color: Theme.sub }
                Text {
                    id: what
                    x: 16
                    width: parent.width - x
                    text: entry.modelData
                    textFormat: Text.PlainText
                    color: Theme.sub
                    font.family: Theme.uiFont
                    font.pixelSize: 13
                    wrapMode: Text.Wrap
                }
            }
        }
    }
    component Act: Button {
        id: act
        property bool soft: false
        opacity: enabled ? 1 : 0.5
        leftPadding: 16
        rightPadding: 16
        Keys.onReturnPressed: click()
        Keys.onEnterPressed: click()
        onActiveFocusChanged: if (activeFocus) root.reveal(act)
        contentItem: Text {
            text: act.text
            color: act.soft ? Theme.text : Theme.bg
            font.family: Theme.uiFont
            font.pixelSize: 13
            font.weight: Font.DemiBold
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
        }
        background: Rectangle {
            implicitWidth: 120
            implicitHeight: 34
            radius: 9
            color: act.soft ? Theme.alpha(Theme.text, act.hovered ? 0.12 : 0.07) : Theme.accent
            // Around the button, where it is seen on every color of it.
            Rectangle {
                visible: act.visualFocus
                anchors.fill: parent
                anchors.margins: -4
                radius: 12
                color: "transparent"
                border.width: 2
                border.color: Theme.accent
            }
        }
    }

    ColumnLayout {
        id: page
        // Room for the ring around a focused button, and for the scroll bar.
        x: 4
        width: root.width - 18
        spacing: 12

        Heading { text: "Export to a file"; Layout.topMargin: 4 }
        Said { text: "Your networks, channels and settings as plain text, for Murk on another computer or on a phone. The file names your networks and channels, your friends and the people you ignore. Your messages are not in it." }
        Said {
            color: Theme.text
            text: root.missing.length ? "Not in the file, because it is or may be secret:" : "Passwords and tokens never go into the file."
        }
        Listed { visible: root.missing.length > 0; lines: root.missing }
        Act { text: "Export settings"; onClicked: saver.open() }
        Said { visible: text.length > 0; text: root.saved; color: Theme.ok }
        Said { visible: text.length > 0; text: root.unsaved; color: Theme.bad }

        Rectangle { Layout.fillWidth: true; Layout.topMargin: 8; Layout.bottomMargin: 4; implicitHeight: 1; color: Theme.line }

        Heading { text: "Import from a file" }
        Said { text: "Murk shows what the file would change. You choose what of it to take over, and nothing changes before that." }
        Act { id: choose; text: root.found ? "Choose another file" : "Choose a file"; soft: root.found !== null; onClicked: opener.open() }
        Said { id: result; visible: text.length > 0; text: root.done; color: Theme.ok }

        ColumnLayout {
            id: incoming
            visible: root.found !== null
            Layout.fillWidth: true
            Layout.topMargin: 8
            spacing: 12

            Heading { text: root.changes.length ? "What would change" : "Nothing to change" }
            Said {
                text: root.changes.length
                    ? "From " + root.fileName + ". Nothing connects now. A new network waits until you connect it, or until Murk next starts if it says so below."
                    : "What " + root.fileName + " says and can be taken over is what you have already."
            }
            Act {
                id: everything
                visible: root.changes.length > 1
                soft: true
                text: root.all ? "Untick all" : "Tick all"
                onClicked: root.agreed = root.all ? [] : root.changes.map(c => c.id)
            }
            Repeater {
                id: rows
                model: root.changes
                CheckBox {
                    id: row
                    required property var modelData
                    readonly property bool replaces: modelData.from !== null
                    Layout.fillWidth: true
                    // An unticked box says nothing by itself, so all of it is read out.
                    Accessible.name: [modelData.title]
                        .concat(replaces ? ["Replaces " + modelData.from, "with " + modelData.to] : ["Adds " + modelData.to])
                        .concat(modelData.notes).join(". ")
                    checked: root.agreed.includes(modelData.id)
                    onToggled: {
                        root.agree(modelData.id, checked)
                        // A click has replaced the binding.
                        checked = Qt.binding(() => root.agreed.includes(modelData.id))
                    }
                    Keys.onReturnPressed: { toggle(); toggled() }
                    Keys.onEnterPressed: { toggle(); toggled() }
                    onActiveFocusChanged: if (activeFocus) root.reveal(row)
                    padding: 12
                    leftPadding: 44
                    background: Rectangle {
                        radius: 12
                        color: Theme.alpha(Theme.text, row.hovered ? 0.08 : 0.04)
                        border.width: row.visualFocus ? 2 : 1
                        border.color: row.visualFocus ? Theme.accent
                            : row.replaces ? Theme.alpha(Theme.warn, 0.6) : "transparent"
                    }
                    indicator: Rectangle {
                        x: 12
                        y: 12
                        width: 20
                        height: 20
                        radius: 6
                        color: row.checked ? Theme.accent : "transparent"
                        border.color: row.checked ? Theme.accent : Theme.sub
                        Text { anchors.centerIn: parent; text: "✓"; visible: row.checked; color: Theme.bg; font.pixelSize: 13; font.weight: Font.Bold }
                    }
                    contentItem: Column {
                        id: about
                        spacing: 4
                        Text {
                            width: about.width
                            text: row.modelData.title
                            textFormat: Text.PlainText
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: 14
                            font.weight: Font.DemiBold
                            wrapMode: Text.Wrap
                        }
                        Rectangle {
                            visible: row.replaces
                            width: tag.implicitWidth + 12
                            height: tag.implicitHeight + 4
                            radius: 5
                            color: Theme.alpha(Theme.warn, 0.16)
                            Text { id: tag; anchors.centerIn: parent; text: "Replaces what you have"; color: Theme.dark ? Theme.warn : Theme.text; font.family: Theme.uiFont; font.pixelSize: 11; font.weight: Font.DemiBold }
                        }
                        Repeater {
                            model: row.replaces
                                ? ["Now: " + (row.modelData.from || "nothing"), "Then: " + (row.modelData.to || "nothing")]
                                : ["Adds: " + (row.modelData.to || "nothing")]
                            Text {
                                required property string modelData
                                width: about.width
                                text: modelData
                                textFormat: Text.PlainText
                                color: Theme.sub
                                font.family: Theme.uiFont
                                font.pixelSize: 13
                                wrapMode: Text.Wrap
                            }
                        }
                        Repeater {
                            model: row.modelData.notes
                            Item {
                                id: note
                                required property string modelData
                                width: about.width
                                height: warning.implicitHeight
                                Rectangle { width: 3; height: parent.height; radius: 2; color: Theme.warn }
                                Text {
                                    id: warning
                                    x: 10
                                    width: parent.width - x
                                    text: note.modelData
                                    textFormat: Text.PlainText
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: 12
                                    wrapMode: Text.Wrap
                                }
                            }
                        }
                    }
                }
            }
            Said {
                visible: root.found !== null && root.found.leftOut.length > 0
                color: Theme.text
                text: "In the file, and not taken over:"
            }
            Listed {
                visible: root.found !== null && root.found.leftOut.length > 0
                lines: root.found ? root.found.leftOut : []
            }
            // After all of them, so that nobody agrees to what they have not passed.
            Act {
                visible: root.changes.length > 0
                enabled: root.agreed.length > 0
                text: root.agreed.length === 0 ? "Nothing is ticked"
                    : root.agreed.length === 1 ? "Make 1 change" : "Make " + root.agreed.length + " changes"
                onClicked: root.apply()
            }
        }
        Said { id: problem; visible: text.length > 0; text: root.unread; color: Theme.bad }
        Item { implicitHeight: 8 }
    }
}

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import Murk

// Ctrl+K: jump to any buffer, run a command, or change a setting, by typing.
Popup {
    id: root
    signal openSettings()
    signal addNetwork()
    signal openMentions()
    signal openSearch()
    signal openBrowser()

    modal: true
    // Stop blocking the window as soon as closing starts, not when the fade ends.
    onAboutToHide: modal = false
    onAboutToShow: modal = true
    focus: true
    width: Math.min(620, parent.width - 80)
    x: (parent.width - width) / 2
    y: parent.height * 0.14
    padding: 0
    onOpened: { query.text = ""; query.forceActiveFocus(); sel = 0 }

    Overlay.modal: Rectangle { color: Theme.alpha("#000000", Theme.dark ? 0.5 : 0.25) }
    enter: Transition {
        NumberAnimation { property: "opacity"; from: 0; to: 1; duration: Theme.fast }
        NumberAnimation { property: "scale"; from: 0.97; to: 1; duration: Theme.med; easing.type: Easing.OutCubic }
    }
    exit: Transition { NumberAnimation { property: "opacity"; to: 0; duration: Theme.fast } }

    property int sel: 0

    // What there is, how it is found and in which order is decided in murk-shared
    // (actions.rs).
    readonly property string found: {
        void [Core.buffers, Core.settings, Core.commands]
        return Core.ctl.palette(query.text)
    }
    readonly property var results: JSON.parse(found)
    onResultsChanged: sel = 0

    readonly property var icons: ({
        "server": "◉", "channel": "#", "query": "@", "run": "↵", "theme": "◑",
        "layout:cozy": "☰", "layout:compact": "≡", "joins": "⇆", "mentions": "★", "explore": "◎",
        "search": "⌕", "settings": "⚙", "add-network": "+", "update": "↻"
    })
    function icon(a) {
        return icons[a.kind] || icons[a.id] || icons[a.id.split(":")[0]] || a.id[0]
    }

    function activate(i) {
        if (!results[i])
            return
        const id = results[i].id
        close()
        if (id.startsWith("/"))
            return Core.ctl.submit(id)
        const at = id.indexOf(":")
        if (at > 0) {
            const value = id.slice(at + 1)
            if (id.startsWith("buffer:"))
                Core.ctl.switchTo(Number(value))
            else
                Core.set(id.slice(0, at), value)
            return
        }
        switch (id) {
        case "joins": return Core.set("showJoinsParts", Core.settings.showJoinsParts === false)
        case "mentions": return root.openMentions()
        case "explore": return root.openBrowser()
        case "search": return root.openSearch()
        case "settings": return root.openSettings()
        case "add-network": return root.addNetwork()
        case "update": return Core.ctl.checkUpdate(true)
        }
    }

    background: Rectangle {
        radius: 16
        color: Theme.raised
        border.color: Theme.line
    }

    contentItem: ColumnLayout {
        spacing: 0
        TextField {
            id: query
            Layout.fillWidth: true
            Layout.preferredHeight: 56
            placeholderText: "Jump to a channel, run /command, or change a setting"
            placeholderTextColor: Theme.faint
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: 16
            leftPadding: 20
            background: Item {}
            Keys.onDownPressed: root.sel = Math.min(root.sel + 1, root.results.length - 1)
            Keys.onUpPressed: root.sel = Math.max(root.sel - 1, 0)
            Keys.onReturnPressed: root.activate(root.sel)
            Keys.onEnterPressed: root.activate(root.sel)
        }
        Rectangle { Layout.fillWidth: true; height: 1; color: Theme.line }
        Column {
            Layout.fillWidth: true
            Layout.margins: 8
            Repeater {
                model: root.results
                Rectangle {
                    required property var modelData
                    required property int index
                    width: parent.width
                    height: 42
                    radius: 10
                    color: index === root.sel ? Theme.alpha(Theme.accent, 0.14) : "transparent"
                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 14
                        anchors.rightMargin: 14
                        spacing: 12
                        Text { text: root.icon(modelData); color: index === root.sel ? Theme.accent : Theme.faint; font.family: Theme.monoFont; font.pixelSize: 15; Layout.preferredWidth: 18; horizontalAlignment: Text.AlignHCenter }
                        Text { text: modelData.title; color: Theme.text; font.family: Theme.uiFont; font.pixelSize: 14; font.weight: Font.Medium }
                        Text { Layout.fillWidth: true; text: modelData.hint; color: Theme.faint; font.family: Theme.uiFont; font.pixelSize: 12; elide: Text.ElideRight; horizontalAlignment: Text.AlignRight }
                    }
                    MouseArea { anchors.fill: parent; hoverEnabled: true; onEntered: root.sel = index; onClicked: root.activate(index) }
                }
            }
            Text {
                visible: root.results.length === 0
                width: parent.width
                height: 48
                verticalAlignment: Text.AlignVCenter
                horizontalAlignment: Text.AlignHCenter
                text: "Nothing matches. Try /join #" + query.text.replace(/^#/, "")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 13
            }
        }
        Text {
            Layout.fillWidth: true
            Layout.bottomMargin: 10
            horizontalAlignment: Text.AlignHCenter
            text: "↑↓ to move  ·  Enter to go  ·  Esc to close"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 11
        }
    }
}

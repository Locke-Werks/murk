import QtQuick

// Plays an animated GIF over the still picture of the same file, which keeps the
// size and place and is seen again whenever this stops. Nothing is loaded while it
// does not play, and only the current frame is held while it does.
Loader {
    id: root
    property string file: ""
    property bool play: false
    property int fillMode: Image.PreserveAspectFit
    property bool mipmap: false
    // The still picture hides behind this, or it would show through clear parts.
    readonly property bool showing: item !== null && item.status === AnimatedImage.Ready

    active: play && file.length > 0 && Window.window !== null
            && Window.visibility !== Window.Hidden && Window.visibility !== Window.Minimized
    sourceComponent: AnimatedImage {
        source: root.file
        fillMode: root.fillMode
        smooth: root.smooth
        mipmap: root.mipmap
        cache: false
    }
}

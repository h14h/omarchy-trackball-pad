import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

BarWidget {
  id: root
  moduleName: "h14h.trackball-pad"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  // Exposed properties so `omarchy agent look plugin --set ...` can preview every state.
  property bool daemonRunning: false
  property bool trackballActive: false
  property string frictionPreset: "medium"
  property real sensitivityValue: 20.0
  property string touchpadName: ""
  property real touchpadWidthMm: 0
  property real touchpadHeightMm: 0
  property bool popupOpen: false

  readonly property string homeDir: Quickshell.env("HOME") || ""
  readonly property string runtimeDir: Quickshell.env("XDG_RUNTIME_DIR") || "/tmp"
  property string stateFilePath: runtimeDir + "/trackball-pad.state"
  readonly property string binPath: homeDir ? (homeDir + "/.local/bin/trackball-pad") : "trackball-pad"

  function close() {
    popupOpen = false
  }

  function presetLabel(key) {
    if (key === "low") return strings.t("preset.low")
    if (key === "high") return strings.t("preset.high")
    return strings.t("preset.medium")
  }

  function sanitizePlain(raw, maxLen) {
    var s = String(raw === undefined || raw === null ? "" : raw)
    s = s.replace(/[\x00-\x1f\x7f<>]/g, "").trim()
    if (s.length > maxLen) s = s.slice(0, maxLen)
    return s
  }

  function parseState(content) {
    var raw = String(content || "").trim()
    if (!raw || raw.length > 4096) return
    try {
      var data = JSON.parse(raw)
      if (!data || typeof data !== "object") return
      root.daemonRunning = !!data.running
      root.trackballActive = !!data.active && root.daemonRunning

      var p = sanitizePlain(data.preset, 16).toLowerCase()
      if (p === "low" || p === "medium" || p === "high" || p === "custom") {
        root.frictionPreset = p
      }

      var sens = Number(data.sensitivity)
      if (isFinite(sens) && sens >= 8 && sens <= 40) {
        root.sensitivityValue = sens
      }

      root.touchpadName = sanitizePlain(data.touchpad, 64)
      var w = Number(data.width_mm)
      var h = Number(data.height_mm)
      root.touchpadWidthMm = (isFinite(w) && w > 0 && w < 400) ? w : 0
      root.touchpadHeightMm = (isFinite(h) && h > 0 && h < 400) ? h : 0
    } catch (e) {
      // Ignore partial reads while state file is being updated
    }
  }

  function runCmd(args) {
    if (cmdProc.running) return
    var full = [root.binPath]
    for (var i = 0; i < args.length; i++) {
      full.push(String(args[i]))
    }
    cmdProc.command = full
    cmdProc.running = true
  }

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  FileView {
    id: stateFile
    path: root.stateFilePath
    watchChanges: root.stateFilePath !== ""
    printErrors: false
    onFileChanged: reload()
    onLoaded: root.parseState(text())
    onLoadFailed: {
      if (root.stateFilePath !== "") {
        root.daemonRunning = false
        root.trackballActive = false
      }
    }
  }

  Process {
    id: cmdProc
    running: false
    onExited: stateFile.reload()
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.trackballActive ? "󰸳" : "󰟸"
    active: root.trackballActive
    dimmed: !root.daemonRunning
    tooltipText: !root.daemonRunning
      ? strings.t("tooltip.offline")
      : (root.trackballActive
          ? strings.t("tooltip.on").arg(root.presetLabel(root.frictionPreset))
          : strings.t("tooltip.off"))

    onPressed: function(mouseButton) {
      if (mouseButton === Qt.RightButton) {
        root.runCmd(["toggle"])
      } else {
        stateFile.reload()
        root.popupOpen = !root.popupOpen
      }
    }
  }

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(300))
    contentHeight: popup.fittedContentHeight(column.implicitHeight)

    Column {
      id: column
      width: parent.width
      spacing: Style.space(10)

      // Header
      Column {
        width: parent.width
        spacing: Style.space(2)

        Text {
          textFormat: Text.PlainText
          text: strings.t("title")
          color: Commons.Color.popups.text
          font.family: Style.font.family
          font.pixelSize: Style.font.subtitle
          font.bold: true
          elide: Text.ElideRight
          width: parent.width
        }

        Text {
          textFormat: Text.PlainText
          text: root.daemonRunning
            ? (root.touchpadName && root.touchpadWidthMm > 0 && root.touchpadHeightMm > 0
                ? strings.t("device.ready")
                    .arg(root.touchpadName)
                    .arg(Commons.I18n.formatNumber(root.touchpadWidthMm, 0))
                    .arg(Commons.I18n.formatNumber(root.touchpadHeightMm, 0))
                : (root.touchpadName || strings.t("device.unknown")))
            : strings.t("setup.missing")
          color: Qt.darker(Commons.Color.popups.text, 1.45)
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
          wrapMode: Text.WordWrap
          width: parent.width
        }
      }

      // Main ON/OFF toggle
      Toggle {
        width: parent.width
        label: strings.t("toggle.label")
        description: root.trackballActive ? strings.t("toggle.desc.on") : strings.t("toggle.desc.off")
        checked: root.trackballActive
        foreground: Commons.Color.popups.text
        accent: Commons.Color.accent
        onClicked: root.runCmd(["toggle"])
      }

      PanelSeparator {
        width: parent.width
        color: Qt.alpha(Commons.Color.popups.text, 0.14)
      }

      // Friction presets
      Column {
        width: parent.width
        spacing: Style.space(6)

        Text {
          textFormat: Text.PlainText
          text: strings.t("section.friction")
          color: Qt.darker(Commons.Color.popups.text, 1.35)
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
          font.bold: true
          width: parent.width
        }

        ButtonGroup {
          width: parent.width
          value: root.frictionPreset
          foreground: Commons.Color.popups.text
          background: Commons.Color.popups.background
          accent: Commons.Color.accent
          options: [
            { value: "low", label: strings.t("preset.low") },
            { value: "medium", label: strings.t("preset.medium") },
            { value: "high", label: strings.t("preset.high") }
          ]
          onChanged: function(nextPreset) {
            root.frictionPreset = nextPreset
            root.runCmd(["preset", nextPreset])
          }
        }
      }

      // Sensitivity slider
      Column {
        width: parent.width
        spacing: Style.space(4)

        Row {
          width: parent.width

          Text {
            textFormat: Text.PlainText
            text: strings.t("section.sensitivity")
            color: Qt.darker(Commons.Color.popups.text, 1.35)
            font.family: Style.font.family
            font.pixelSize: Style.font.caption
            font.bold: true
            width: parent.width - sensValText.implicitWidth
          }

          Text {
            id: sensValText
            textFormat: Text.PlainText
            text: strings.t("sensitivity.unit").arg(Commons.I18n.formatNumber(Math.round(sensSlider.liveValue), 0))
            color: Commons.Color.popups.text
            font.family: Style.font.family
            font.pixelSize: Style.font.caption
            font.bold: true
          }
        }

        PanelSlider {
          id: sensSlider
          width: parent.width
          bar: root.bar
          minimum: 8
          maximum: 40
          step: 1
          integer: true
          value: root.sensitivityValue
          fillColor: Commons.Color.accent
          knobColor: Commons.Color.popups.text
          onReleased: function(v) {
            var rounded = Math.round(v)
            root.sensitivityValue = rounded
            root.runCmd(["set-sensitivity", String(rounded)])
          }
        }
      }

      Text {
        textFormat: Text.PlainText
        text: strings.t("hint.footer")
        color: Qt.darker(Commons.Color.popups.text, 1.55)
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        wrapMode: Text.WordWrap
        width: parent.width
      }
    }
  }
}

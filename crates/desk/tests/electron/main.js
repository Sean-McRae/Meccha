// The form in a program made with Electron.
const { app, BrowserWindow } = require("electron")
app.whenReady().then(() => {
  const win = new BrowserWindow({ x: 120, y: 90, width: 640, height: 600 })
  win.loadFile("../form.html")
})
app.on("window-all-closed", () => app.quit())

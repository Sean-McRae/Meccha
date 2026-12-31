"""The form in Qt's controls, which draw themselves in one window."""
import sys

from PyQt5.QtCore import Qt
from PyQt5.QtWidgets import QApplication, QCheckBox, QComboBox, QLabel, QLineEdit, QListWidget, QPushButton, QWidget

app = QApplication(sys.argv)
win = QWidget()
win.setWindowTitle("Desk form")
win.setGeometry(120, 90, 640, 560)


def put(w, x, y, wide, high, name=None):
    w.setParent(win)
    w.setGeometry(x, y, wide, high)
    if name:
        w.setAccessibleName(name)
    return w


said = put(QLabel("Nothing yet"), 20, 280, 400, 24)
put(QLabel("Name:"), 20, 20, 60, 24)
name = put(QLineEdit(), 90, 20, 220, 26, "Name")
put(QPushButton("Greet"), 330, 18, 100, 30).clicked.connect(lambda: said.setText("Hello " + name.text()))
put(QCheckBox("Loud"), 20, 60, 100, 24).toggled.connect(lambda on: said.setText("Loud on" if on else "Loud off"))
put(QLabel("Color:"), 20, 98, 60, 24)
color = put(QComboBox(), 90, 96, 140, 28, "Color")
color.addItems(["Red", "Green", "Blue"])
color.currentTextChanged.connect(lambda t: said.setText("Color " + t))
fruits = put(QListWidget(), 20, 140, 200, 120, "Fruits")
fruits.addItems([f"Fruit {i}" for i in range(1, 41)])
fruits.currentTextChanged.connect(lambda t: said.setText("Took " + t))


class Board(QWidget):
    def mousePressEvent(self, e):
        self.at = e.pos()

    def mouseReleaseEvent(self, e):
        d = e.pos() - self.at
        said.setText(f"Drew {d.x()} across and {d.y()} down")


board = put(Board(), 240, 420, 340, 100)
board.setAttribute(Qt.WA_StyledBackground)
board.setStyleSheet("background: white")
win.show()
app.exec_()

"""What the fake Studio shows and plays while RoVibe films it (tests/filming.rs).

Reads the scripts RoVibe sends (`luau.log` in the folder given). The marker's script covers the view in one
colour; the one that starts the action uncovers it, and from then on the view flashes white every second with a
beep at the same moment. The view is a part of a larger window, like Studio's.
"""

import array
import math
import subprocess
import sys
import threading
import time
import tkinter
from pathlib import Path

log = Path(sys.argv[1]) / "luau.log"
RATE = 48000
state = {"go": None}

root = tkinter.Tk()
root.geometry("1500x900+40+30")
root.configure(bg="#2b2b2b")
root.title("world.rbxl - Roblox Studio")
view = tkinter.Canvas(root, width=1300, height=732, highlightthickness=0, bg="#305080")
view.place(x=20, y=110)
ball = view.create_oval(0, 300, 120, 420, fill="#e0a030", outline="")


def sound():
    p = subprocess.Popen(
        ["pacat", "--client-name=RobloxStudioBeta.exe", "--raw", "--format=s16le", "--rate=48000",
         "--channels=1", "--latency-msec=30"],
        stdin=subprocess.PIPE,
        pipesize=4096,
    )
    n = 480
    while True:
        a = array.array("h", [0] * n)
        if state["go"]:
            t0 = time.time() - state["go"]
            for i in range(n):
                u = (t0 + i / RATE) % 1.0
                if t0 > 0.5 and u < 0.12:
                    a[i] = int(20000 * math.exp(-25 * u) * math.sin(2 * math.pi * 880 * u))
        p.stdin.write(a.tobytes())
        p.stdin.flush()


def tick():
    text = log.read_text() if log.exists() else ""
    if state["go"] is None:
        if "RoVibeCamera" in text:
            state["go"] = time.time()
        elif "RoVibeMarker" in text:
            view.configure(bg="#ff00ff")
            view.itemconfigure(ball, state="hidden")
    if state["go"]:
        t = time.time() - state["go"]
        view.itemconfigure(ball, state="normal")
        view.coords(ball, 200 * t % 1200, 300, 200 * t % 1200 + 120, 420)
        view.configure(bg="#ffffff" if t > 0.5 and t % 1.0 < 0.1 else "#305080")
    root.after(8 if state["go"] else 40, tick)


threading.Thread(target=sound, daemon=True).start()
tick()
root.mainloop()

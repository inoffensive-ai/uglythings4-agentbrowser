#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Live flowing action-log sidebar for agent-browser with configurable log level."""

import json
import os
import time
import tkinter as tk
from tkinter import ttk

ROOT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LOG_FILE = os.environ.get("AGENT_FLIGHT_LOG", os.path.join(ROOT_DIR, "logs", "flight_recorder.jsonl"))


class LogSidebar:
    def __init__(self, root: tk.Tk) -> None:
        self.root = root
        self.root.title("Agent-Browser Action Log")
        self.root.geometry("420x860+1490+40")
        self.root.configure(bg="#111418")
        self.level = tk.StringVar(value=os.environ.get("AGENT_LOG_LEVEL", "standard"))
        self.manual_only = tk.BooleanVar(value=True)
        self.offset = 0

        top = tk.Frame(root, bg="#1b2028", padx=8, pady=6)
        top.pack(fill=tk.X)

        tk.Label(top, text="Level:", fg="#c9d1d9", bg="#1b2028", font=("monospace", 9, "bold")).pack(side=tk.LEFT)
        box = ttk.Combobox(top, textvariable=self.level, values=["minimal", "standard", "verbose"], width=9, state="readonly")
        box.pack(side=tk.LEFT, padx=(4, 10))
        box.bind("<<ComboboxSelected>>", lambda _e: self.reload())

        tk.Checkbutton(
            top,
            text="Manual-only",
            variable=self.manual_only,
            fg="#7ee787",
            bg="#1b2028",
            selectcolor="#111418",
            activebackground="#1b2028",
            font=("monospace", 9),
        ).pack(side=tk.LEFT)

        tk.Button(top, text="Clear", command=self.clear_view, bg="#21262d", fg="#c9d1d9", relief=tk.FLAT).pack(side=tk.RIGHT)

        self.text = tk.Text(
            root,
            bg="#0d1117",
            fg="#c9d1d9",
            insertbackground="#c9d1d9",
            font=("monospace", 9),
            wrap=tk.WORD,
            borderwidth=0,
            padx=8,
            pady=8,
        )
        self.text.pack(fill=tk.BOTH, expand=True)
        self.text.tag_configure("op", foreground="#79c0ff", font=("monospace", 9, "bold"))
        self.text.tag_configure("warn", foreground="#ffa657")
        self.text.tag_configure("dim", foreground="#8b949e")
        self.text.configure(state=tk.DISABLED)

        self.poll_file()

    def clear_view(self) -> None:
        self.text.configure(state=tk.NORMAL)
        self.text.delete("1.0", tk.END)
        self.text.configure(state=tk.DISABLED)

    def reload(self) -> None:
        self.offset = 0
        self.clear_view()
        self.poll_file(reschedule=False)

    def format_entry(self, ev: dict) -> list[tuple[str, str]]:
        lvl = self.level.get()
        ts = time.strftime("%H:%M:%S", time.localtime(ev.get("ts", 0)))
        op = ev.get("op", "?")
        findings = ev.get("scanner_findings", 0)
        preview = ev.get("preview", "")
        sha = ev.get("payload_sha256", "")[:12]

        parts = [(f"[{ts}] ", "dim"), (f"{op}", "op")]
        if lvl == "minimal":
            if preview:
                parts.append((f"  {preview[:70]}", ""))
        elif lvl == "standard":
            if findings:
                parts.append((f" [findings={findings}]", "warn"))
            if preview:
                parts.append((f"\n  {preview[:140]}", ""))
        else:  # verbose
            parts.append((f" [findings={findings} sha={sha} trust={ev.get('trust', '')}]", "warn" if findings else "dim"))
            if preview:
                parts.append((f"\n  {preview}", ""))
        parts.append(("\n", ""))
        return parts

    def poll_file(self, reschedule: bool = True) -> None:
        if os.path.exists(LOG_FILE):
            size = os.path.getsize(LOG_FILE)
            if size < self.offset:
                self.offset = 0
            if size > self.offset:
                with open(LOG_FILE, "r", encoding="utf-8", errors="replace") as f:
                    f.seek(self.offset)
                    chunk = f.read()
                    self.offset = f.tell()
                self.text.configure(state=tk.NORMAL)
                for line in chunk.splitlines():
                    line = line.strip()
                    if not line:
                        continue
                    try:
                        ev = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    for txt, tag in self.format_entry(ev):
                        self.text.insert(tk.END, txt, tag if tag else ())
                self.text.see(tk.END)
                self.text.configure(state=tk.DISABLED)
        if reschedule:
            self.root.after(250, self.poll_file)


if __name__ == "__main__":
    root = tk.Tk()
    LogSidebar(root)
    root.mainloop()

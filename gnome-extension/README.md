# GNOME extension

GNOME does not tell applications which windows are open. deskwing sees them through XWayland and
the accessibility service, with [some gaps](../README.md#wayland). With this extension it sees all of
them, with their place and size, and the accessibility of the desktop can stay off.

```sh
cp -r deskwing@joseluk.github.io ~/.local/share/gnome-shell/extensions/
```

Log out and in again, because GNOME looks for new extensions when it starts. Then:

```sh
gnome-extensions enable deskwing@joseluk.github.io
```

deskwing uses it when it is there. Your application needs no change.

The extension only reads. It tells the title, the process, the place and the size of each window to
**any program of the session** that asks, which is what X11 does and what GNOME avoids. Tell the user
before you ask them to install it.

It is made for GNOME 45 to 50, and tested on 46 and 50.

// Tells deskwing about the windows of GNOME Shell, which no protocol of GNOME does. It only reads.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'io.github.joseluk.Deskwing';
const PATH = '/io/github/joseluk/Deskwing';
const INTERFACE = `
<node>
  <interface name="io.github.joseluk.Deskwing.Windows">
    <method name="List">
      <arg type="s" direction="out" name="windows"/>
    </method>
    <signal name="Changed">
      <arg type="s" name="active"/>
    </signal>
  </interface>
</node>`;

// What the user switches to. Menus, tooltips and the desktop itself have other types.
const TYPES = [Meta.WindowType.NORMAL, Meta.WindowType.DIALOG, Meta.WindowType.MODAL_DIALOG];

function isOpen(window) {
    return TYPES.includes(window.get_window_type()) && !window.is_skip_taskbar();
}

function describe(window) {
    const at = window.get_frame_rect();
    return {
        id: String(window.get_id()),
        pid: window.get_pid(),
        title: window.get_title() ?? '',
        app: window.get_wm_class() ?? '',
        x: at.x, y: at.y, width: at.width, height: at.height,
    };
}

function active() {
    const window = global.display.focus_window;
    return window && TYPES.includes(window.get_window_type()) ? describe(window) : null;
}

export default class DeskwingExtension extends Extension {
    enable() {
        this._service = Gio.DBusExportedObject.wrapJSObject(INTERFACE, this);
        this._service.export(Gio.DBus.session, PATH);
        // Whoever listens hears about the window in front as soon as the name is there, also when
        // the screen is unlocked, because GNOME stops its extensions while it is locked.
        this._name = Gio.bus_own_name_on_connection(Gio.DBus.session, BUS_NAME,
            Gio.BusNameOwnerFlags.NONE, () => this._report(), null);
        this._focus = global.display.connect('notify::focus-window', () => this._follow());
        this._follow();
    }

    disable() {
        global.display.disconnect(this._focus);
        this._unfollow();
        Gio.bus_unown_name(this._name);
        this._service.unexport();
        this._service = null;
    }

    // Called over the bus.
    List() {
        const windows = global.display.list_all_windows().filter(isOpen);
        // From the bottom of the stack to the top.
        const open = global.display.sort_windows_by_stacking(windows).reverse().map(describe);
        return JSON.stringify({active: active(), open});
    }

    _follow() {
        this._unfollow();
        this._window = global.display.focus_window;
        this._title = this._window?.connect('notify::title', () => this._report());
        // A window that closes stops being followed before it is gone.
        this._closed = this._window?.connect('unmanaging', () => this._unfollow());
        this._report();
    }

    _unfollow() {
        if (this._window) {
            this._window.disconnect(this._title);
            this._window.disconnect(this._closed);
        }
        this._window = null;
    }

    _report() {
        this._service?.emit_signal('Changed',
            new GLib.Variant('(s)', [JSON.stringify(active())]));
    }
}

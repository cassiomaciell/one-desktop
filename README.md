# One Desktop

A lightweight, Windows utility that brings **Show Desktop** (`Win + D`) to **a single monitor**, specifically the monitor currently containing your mouse cursor.

## Usage

Run `one-desktop.exe`.

- Press **`Win + D`** to minimize/restore windows on the monitor where the mouse cursor is currently located.
- Right-click the **One Desktop** icon in the system tray to:
  - Toggle **Enabled** (pause/resume)
  - Switch shortcut between **`Win + D`** and **`Win + Shift + D`**
  - **Exit**

### Optional Command-Line Flags

- `--win-d`: start in `Win + D` mode (default)
- `--win-shift-d`: start in `Win + Shift + D` mode

## Building from Source

Requires the Rust MSVC toolchain (`x86_64-pc-windows-msvc`) and Windows SDK (`rc.exe`):

```powershell
cargo test
cargo build --release
```

The standalone release binary is written to `target\release\one-desktop.exe`.

## Running Automatically at Logon

### Option 1: With Administrator Privileges (Recommended)

Windows does not allow normal apps to minimize windows that are running as Administrator (such as Task Manager, installers, or elevated terminals). Running One Desktop as Administrator ensures `Win + D` can minimize **every** window on your monitor, and using Task Scheduler lets it start automatically without showing a UAC popup each time you sign in:

1. Press `Win + S`, search for **Task Scheduler**, and open it.
2. In the right-hand **Actions** panel, click **Create Task...**.
3. **General** tab:
   - Enter a name (for example, `One Desktop`).
   - Check **Run with highest privileges**.
4. **Triggers** tab:
   - Click **New...**, set **Begin the task** to **At log on**, select **Specific user** (your account), and click **OK**.
5. **Actions** tab:
   - Click **New...**, leave **Action** as **Start a program**, click **Browse...** to select `one-desktop.exe`, and click **OK**.
6. **Conditions** tab:
   - If you're on a laptop, uncheck **Start the task only if the computer is on AC power**.
7. **Settings** tab:
   - Uncheck **Stop the task if it runs longer than**.
8. Click **OK** to save.

### Option 2: Standard User (Quick Setup)

If you don't need to minimize Administrator windows, you can use the Windows Startup folder instead:

1. Press `Win + R` to open the **Run** dialog.
2. Type `shell:startup` and press **Enter** to open your Startup folder.
3. Right-click `one-desktop.exe`, select **Create shortcut**, and move that shortcut into the Startup folder.

## License

[MIT](LICENSE)

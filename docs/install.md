# Installation guide

This sets up OpenStage Audio (OSA) on up to three Windows 11 computers:

- **Console laptop**: plugged into the WING. It sends the 48 channels.
- **Reaper laptop**: records the channels and makes the mix.
- **Streaming computer**: plays the mix, so OBS can stream it.

**Only have two laptops?** Let the console laptop do the streaming computer's job too. Do Part A
and Part C on that laptop, and skip the steps in Part C that are marked "already done".

OSA has not been tried with a real WING or with OBS yet, or between real computers in this
version. Try everything before you rely on it in a show.

## Before you start

- **Use the same version everywhere.** Old and new versions do not find each other.
- **Connect all computers to the same router or network switch**, with cables if you can. Wi-Fi
  on both ends lost most of the sound in an earlier test.
- **Turn the volume down.** The test tones can be loud.
- **You need an administrator account** on each computer for one step.

Each computer has its own zip file:

- `1 Console laptop.zip`
- `2 Reaper laptop.zip`
- `3 Streaming computer.zip`

### Unpack a zip

1. Copy the zip to the computer it is for.
2. Right-click it and choose **Properties**. If there is an **Unblock** box at the bottom, tick it
   and press **OK**. Windows shows it for files that came from the internet.
3. Right-click the zip again and choose **Extract All**.
4. Put the folder somewhere permanent, such as Documents.

### Open a window to type commands in

**Normal window:** open the folder, right-click an empty spot and choose **Open in Terminal**.

**Administrator window:** only used where this guide says so.

1. In File Explorer, right-click the folder and choose **Copy as path**.
2. Right-click the Start button and choose **Terminal (Admin)**. Answer **Yes**.
3. Type `cd` and a space, paste with Ctrl+V, and press Enter.

Programs are started with `.\` in front, such as `.\osa list`. When a message on the screen says
`run "osa pair"`, type `.\osa pair`.

---

## Part A: Console laptop

Uses `1 Console laptop.zip`.

**A1. Let it through the firewall.** In an administrator window:

    powershell -ExecutionPolicy Bypass -File .\allow-network.ps1

You should see: `Windows Firewall now lets in UDP ports 47800 to 47803 from the local network.`
Close that window, and use a normal one from here on.

**A2. Give it a name:**

    .\osa name Stage

**A3. Make the secret code:**

    .\osa pair

It asks whether another computer already has a code. Answer **n**. It then shows a code like
`XXXXX-XXXXX-XXXXX-XXXXX`. Write it down, because the other computers need it. To see it again,
type `.\osa code`.

**A4. Start sending.** Without the WING, this sends 48 test tones, a different one on each channel:

    .\osa-send

Leave this window open. It says that nobody is listening yet, which is right for now.

**With the WING**, do this instead:

1. Install Behringer's WING USB driver, and connect the WING with a USB cable.
2. On the WING, set the USB audio to 48 x 48 and the sample rate to 48 kHz. In the routing, choose
   which channels go to USB.
3. Start sending with this command, and check that it says 48 channels:

       .\osa-send --device wing --host asio

---

## Part B: Reaper laptop

Uses `2 Reaper laptop.zip`. Install [Reaper](https://www.reaper.fm), 64-bit, if it is not there yet.

**B1. Close Reaper.** The driver cannot be replaced while Reaper uses it.

**B2. Install the driver.** This also replaces an older one. In an administrator window:

    powershell -ExecutionPolicy Bypass -File .\install-driver.ps1 -AllowNetwork

You should see two lines: that OpenStage Audio was installed, and that the firewall lets it
through. Close that window, and use a normal one from here on.

**B3. Give it a name:**

    .\osa name Studio

**B4. Type in the secret code:**

    .\osa pair

Answer **y**, then type the code from the console laptop.

**B5. Choose the device in Reaper.**

1. Open **Options > Preferences > Audio > Device**.
2. Set **Audio system** to **ASIO**, and **ASIO Driver** to **OpenStage Audio**.
3. Tick **Enable inputs**, with input 1 as the first and input 48 as the last.
4. Set the output range to outputs 1 and 2.
5. Press **OK**.

You will not hear Reaper on this laptop now. Its sound goes to the streaming computer.

---

## Part C: Streaming computer

Uses `3 Streaming computer.zip`.

**C1. Let it through the firewall** (already done if this is also the console laptop). In an
administrator window:

    powershell -ExecutionPolicy Bypass -File .\allow-network.ps1

Close that window, and use a normal one from here on.

**C2. Give it a name** (already done if this is also the console laptop):

    .\osa name Stream

**C3. Type in the secret code** (already done if this is also the console laptop):

    .\osa pair

Answer **y**, then type the code from the console laptop.

**C4. Start the player:**

    .\osa-listen

Leave the window open. You can also double-click `osa-listen.exe`.

**C5. In OBS**, add a source of the type **Application Audio Capture** and choose `osa-listen`.
Do not capture the desktop audio as well, or the mix is heard twice.

---

## Part D: Connect them

Keep `osa-send`, Reaper and `osa-listen` open. Do this once, on any of the computers.

**D1. See whether everything is there:**

    .\osa list

It should show `Stage/console`, `Studio/mix`, `Studio/inputs` and `Stream/speakers`. With two
laptops, the last one is `Stage/speakers`. If Studio is missing, click on Reaper's window and
try again.

**D2. Send the console's channels to Reaper:**

    .\osa connect stage/console studio/inputs

**D3. Send Reaper's mix to the streaming computer:**

    .\osa connect studio/mix stream/speakers

With two laptops, use this instead:

    .\osa connect studio/mix stage/speakers

Each command should end with `It works`. The computers remember this, and connect again by
themselves after a restart.

If you would rather choose from a list, type `.\osa connect` on its own.

---

## Part E: Check that it works

1. **Channels:** in Reaper, add a few tracks, choose inputs 1, 2 and 48, and record for a minute.
   With test tones, each track should have its own tone.
2. **Mix:** play a song in Reaper. You should hear it on the streaming computer.
3. **Recovery:** close `osa-send` and start it again. The sound should be back within a few
   seconds. Then pull out a network cable for a few seconds and plug it back in.

---

## Every time after this

1. Start `osa-send` on the console laptop, as in A4.
2. Open Reaper.
3. Open `osa-listen` on the streaming computer.

They connect by themselves.

To start the programs when you sign in to Windows, run one of these on the computer it is for:

    .\osa autostart osa-send --device wing --host asio
    .\osa autostart osa-listen

`.\osa autostart off` stops that again.

## If something goes wrong

**Start with this**, on each computer. It names the problems it finds:

    .\osa check

- **Windows says it protected your PC.** OSA's programs are not signed, so Windows does not know
  them. If the file came from your own OSA zip, choose **More info**, then **Run anyway**.
- **"Running scripts is disabled".** Type the whole command, including
  `powershell -ExecutionPolicy Bypass -File`.
- **"Access is denied", or a message about administrator.** Use an administrator window.
- **"The driver is in use".** Close Reaper and any other audio program, then try again.
- **The computers do not find each other.** Check that they are on the same router, that none uses
  guest Wi-Fi, and that a VPN is turned off.
- **"Has another system code".** Run `.\osa pair --new` on that computer, answer **y**, and type
  the code from the console laptop.
- **Connected, but Reaper gets no sound.** In Reaper's device settings, press **ASIO
  Configuration**. If a line starts with `from`, without a `#` in front, delete it, save, and
  reopen Reaper.
- **Gaps in the sound.** Use cables. On the Reaper laptop, `delay_ms` in those same settings can
  be raised, for example from 100 to 200.

## Remove it

In an administrator window, with Reaper closed.

Reaper laptop:

    powershell -ExecutionPolicy Bypass -File .\install-driver.ps1 -Uninstall

Console laptop and streaming computer:

    powershell -ExecutionPolicy Bypass -File .\allow-network.ps1 -Remove

Then run `.\osa autostart off` in a normal window if you used it, and delete the folder.

## Keep in mind

The sound is not encrypted, so only use a network you trust. Anyone with the secret code can
connect to your computers, so keep it to yourself.

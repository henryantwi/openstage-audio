# Installation guide

This sets up OpenStage Audio (OSA) on up to three Windows 11 computers:

- **Console laptop**: plugged into the WING. It sends the 48 channels.
- **Reaper laptop**: records the channels and makes the mix.
- **Streaming computer**: plays the mix, so OBS can stream it.

**Only have two laptops?** Let the console laptop do the streaming computer's job too.
[Pictures of these and other setups](architecture/README.md#example-setups) show what goes where.

OSA has not been tried with a real WING or with OBS yet. Try everything before you rely on it in
a show.

## Before you start

- **Use the same installer on every computer.** Old versions do not know everything that new ones
  do.
- **Connect all computers to the same router or network switch**, with cables if you can. Wi-Fi
  works, but the sound can drop out.
- **Turn the volume down.** The test tones can be loud.
- **You need an administrator account** on each computer, only to install.
- **Close old OSA windows** if you used an older version: `osa-send`, `osa-listen` and Reaper.

## 1. Install it, on every computer

1. Copy `OpenStage Audio Setup.exe` to the computer, and double-click it.
2. If a blue window says that **Windows protected your PC**, choose **More info**, and then
   **Run anyway**. Windows says that because the file is not signed. Only do it with a file that
   came from you.
3. Press **Install**, and answer **Yes** when Windows asks.
4. Press **Open the Controller**.

That is all there is to install. It is the same on every computer, and the firewall is set up too.

## 2. Give them the same system code

The code keeps strangers out. All of this is in the **OSA Controller**, on the page **This
computer**.

1. On the first computer, give it a name, such as `Stage`. Then press **Make a new code**.
2. Press **Show the code**, and write it down.
3. On each other computer, give it a name, such as `Studio` or `Stream`. Then type the code under
   **Enter the code of your other computers**, and press **Use this code**.

Keep the code to yourself. Whoever has it can change your connections.

## 3. Tell each computer what it does

**Console laptop.** On the page **This computer**, under **Send a console**, choose the audio
device. Without the WING, choose **Test tones**, a different one on each channel. Then press
**Start sending**.

With the WING, do this first:

1. Install Behringer's WING USB driver, and connect the WING with a USB cable.
2. On the WING, set the USB audio to 48 x 48 and the sample rate to 48 kHz. In the routing, choose
   which channels go to USB.
3. In the Controller, press **Look again**, and choose the WING with **ASIO** behind its name.

**Streaming computer.** On the page **This computer**, under **Play a mix**, press **Start
playing**. A small window opens, whose icon is red. In OBS, add a source of the type
**Application Audio Capture**, and choose `osa-listen`. Do not capture the desktop audio as well, or
the mix is heard twice.

**Reaper laptop.** Install [Reaper](https://www.reaper.fm), 64-bit, if it is not there yet.

1. Open **Options > Preferences > Audio > Device**.
2. Set **Audio system** to **ASIO**, and **ASIO Driver** to **OpenStage Audio**.
3. Tick **Enable inputs**, with input 1 as the first and input 48 as the last.
4. Set the output range to outputs 1 and 2, and press **OK**.
5. Open **Options > Preferences > Audio**, and take the tick off **Close audio device when stopped
   and application is inactive**. Otherwise, the connection stops whenever you click on another
   window.

You do not hear Reaper on this laptop now. Its sound goes to the streaming computer.

To let the sender or the mix player start by themselves, turn on **Start with Windows** there.

## 4. Connect them

Do this once, in the Controller on any of the computers. Open the page **Patch**.

1. On the left, under **Who plays**, choose the inputs of the Reaper laptop, such as
   `Studio/inputs`. Then open the list after **plays** at the top, and choose the console laptop,
   such as `Stage/console`. Every input plays the channel with the same number.
2. Choose the speakers of the streaming computer on the left, such as `Stream/speakers`. Then
   choose the mix of the Reaper laptop after **plays**, such as `Studio/mix`.

To patch single channels, click on the grid. Inputs are on the left, and channels on top. Ctrl+Z
takes a change back.

The computers remember everything, and connect again by themselves after a restart. You can close
the Controller at any time, and the sound goes on.

## 5. Check that it works

1. **Channels:** in Reaper, add a few tracks, choose inputs 1, 2 and 48, and record for a minute.
   With test tones, each track has its own tone.
2. **Mix:** play a song in Reaper. You hear it on the streaming computer.
3. **Problems:** look at the page **Problems** in the Controller. It says what needs a look, and
   what to do about it.

## Before a show

- **Name the channels** on the page **Channel names**, such as "Lead vocal".
- **Save the setup** on the page **Saved setups**, such as "Sunday service". If somebody changes
  something, one click brings it back.
- **Lock each computer** with the lock at the bottom left, or on the page **Computers**. Then nobody changes
  it by accident.

## Every time after this

1. Open the Controller on the console laptop, and press **Start sending** if it does not start with
   Windows.
2. Open Reaper.
3. Do the same with **Start playing** on the streaming computer.

They connect by themselves.

## If something goes wrong

Open the page **Problems** first. The page **Log** tells what happened earlier on that computer.

- **The sound has gaps.** Use cables. If you cannot, open **OSA Virtual Soundcard** in the start
  menu of the Reaper laptop, and raise the **waiting time**. 100 ms is good for a cable, and Wi-Fi
  may need up to 500 ms. Some Wi-Fi stops for seconds, and no waiting time covers that.
- **A computer is missing.** It only shows up while one of its OSA programs runs. Check that all
  are on the same router, that none uses guest Wi-Fi, and that a VPN is turned off.
- **"Not part of this system".** That computer has another code. Enter the right one there, with
  **Use another code**.
- **Reaper does not offer OpenStage Audio.** Use the 64-bit version of Reaper, and start it again
  after you install OSA.
- **Something else.** Open the folder on the page **Log**. The files in it say everything that
  happened, one line for each event, so somebody who helps you can read them.

## Update or remove it

To update, run the new installer on every computer. Your settings stay. You do not have to close
anything first, but do not do it during a service: the sender and the mix player stop for some
seconds, and then go on with the new version. Reaper uses it once you open it again.

To remove it, open **Settings > Apps > Installed apps** in Windows, find **OpenStage Audio**, and
choose **Uninstall**. It asks whether to delete your settings too.

## Keep in mind

The sound is not encrypted, so only use a network you trust.

## Without the windows

Everything also works from a command line, with `osa` in `C:\Program Files\OpenStage Audio`. The
[README](../README.md#from-the-command-line) tells how.

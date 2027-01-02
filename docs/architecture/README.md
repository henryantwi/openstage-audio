# How OpenStage Audio works

![The console laptop sends 48 channels to the Reaper laptop, which sends the stereo mix to the streaming computer. The Controller gives all three instructions](how-it-works.svg)

## Follow the sound

1. **The WING** gives its channels to the console laptop over USB.
2. **`osa-send`** takes all of them, 48 at most, and sends them over the network.
3. **OSA Virtual Soundcard** receives them on the Reaper laptop. Reaper sees an ordinary sound card
   with 48 inputs, and records from it.
4. **Reaper** plays its stereo mix into outputs 1 and 2 of the same sound card.
5. **`osa-listen`** receives that mix on the streaming computer and plays it. OBS captures it there,
   adds the picture, and streams both.

Nothing goes back to the WING, so OSA cannot change what the room hears.

## What keeps it together

| Part | What it does |
|---|---|
| **The Controller** | Tells the others who plays what. The sound never goes through it, so closing it stops nothing |
| **The system code** | Every instruction is signed with it. Computers without the code are ignored. It does not hide the sound |
| **Memory** | Each computer that plays something remembers what it plays, and asks for it again after a restart |
| **Waiting time** | What arrives is held for a moment before it plays, 100 ms in Reaper and 200 ms in `osa-listen`. That hides small delays of the network |
| **Send that again** | A receiver that misses a packet asks for it again, while there is still time to play it |
| **One clock** | No two computers run at exactly the same speed. Each receiver follows the sender, so the sound does not drift |

The programs find each other by themselves. They use these UDP ports, which the installer opens for
computers on the same local network:

| Port | Used by |
|---|---|
| 47800 | OSA Virtual Soundcard |
| 47801 | `osa-listen` |
| 47802 | `osa-send` |
| 47803 | All of them, to find each other |

The [protocol](../protocol.md) describes every message.

## Example setups

The same installer goes on every computer. The [installation guide](../install.md) shows each step.
`Stage`, `Studio` and `Stream` are only examples of names.

None of these has been tried with a real WING or OBS yet. Setup 4 has been tried with 8 channels
between two laptops on Wi-Fi, using an older version without the windows.

### Setup 1: three computers

For a full service or show. Each computer has one job, so a problem with the stream does not touch
the recording.

![Setup 1](setup-1-three-computers.svg)

| On the page Patch | plays |
|---|---|
| `Studio/inputs` | `Stage/console` |
| `Stream/speakers` | `Studio/mix` |

### Setup 2: two laptops

The console laptop also plays the mix and streams it. It has more to do, so try it for as long as a
real service first.

![Setup 2](setup-2-two-laptops.svg)

| On the page Patch | plays |
|---|---|
| `Studio/inputs` | `Stage/console` |
| `Stage/speakers` | `Studio/mix` |

### Setup 3: recording, with a backup

Two laptops record the same channels. `osa-send` sends to up to four computers, if the network is
fast enough. Each of them has its own patch.

![Setup 3](setup-3-backup.svg)

| On the page Patch | plays |
|---|---|
| `Studio/inputs` | `Stage/console` |
| `Backup/inputs` | `Stage/console` |

Without the backup laptop, this is the smallest setup for recording.

### Setup 4: practice at home

No console is needed. On `Stage`, choose **Test tones** under **Send a console**. Turn the volume
down first.

![Setup 4](setup-4-practice.svg)

| On the page Patch | plays |
|---|---|
| `Studio/inputs` | `Stage/console` |
| `Stage/speakers` | `Studio/mix` |

Wi-Fi is fine for practice. If the sound has gaps, raise the waiting time.

## Which network

- **48 channels need about 61 Mbit/s for each computer that receives them.** So use a network switch
  or router with gigabit ports, and cables.
- **The mix needs little**, about 3 Mbit/s.
- **Wi-Fi can stop for seconds.** No waiting time covers that, so do not use it in a show.

## Change a picture

Each picture has three files: the `.yaml` describes it, the `.drawio` opens in
[draw.io](https://app.diagrams.net), and the `.svg` is the picture itself. They were made with the
`architecture-diagrams` skill of Claude Code. The logos of OBS Studio and YouTube come from
[Simple Icons](https://simpleicons.org) and belong to their owners.

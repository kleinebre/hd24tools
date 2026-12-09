# Right-Click Hold for Transport Buttons

We are updating the user interface so that buttons on the LRC can be
paired by a right click of the first button followed by a left click
of the second button.

For instance, on the HD24 recorder, "set loc" combined with "punch in"
sets the "punch in" locate point, whereas just pressing "punch in"
will jump to this "punch in" locate point. Since we cannot hold down
two UI buttons at once, this behaviour is simulated by right-clicking
"set loc" and then following up with a left-clicked "punch in".
This is already implemented.

The next big thing to implement is record button behaviour. On the
HD24 recorder, the record button on its own does nothing; it must
always be combined with the play button to achieve anything.

This means the behaviour should be changed.

1. Transport stopped, rec button clicked

Current behaviour: Lights up the LED of the "Rec" button.
Following up with "play" button will activate recording mode.
Instead, this will require a paired rec+play button (right
click either one, then left click either other one).

Left-clicking the record button on its own will press it down
on mouse down and up on mouse up. With transport stopped
this shows the same timed hint as "set loc": "right click to hold".
A lone left or right click of the record button never sends a
record command and never changes the record state, even when no
tracks are armed.

Punch in currently only requires clicking the rec button during
playback; this should be paired rec+play (either one can be
right-clicked first). left clicking either play or rec
individually during a punch in will put the recorder back in play mode.
#
Second button press of a pair results in button springing up again.

Only one button can be "held" and it is the last button being
right-clicked.


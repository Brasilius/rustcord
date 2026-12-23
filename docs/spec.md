# spec.md

design a discord client TUI with the following acceptance criteria and tasks

-[x] tech stack + supported software interfaces
-[x] log in method
-[x] features


## tech stack
- ratatui 
- any other needed rust libraries
- intended for usage with the capabilities associated with Kitty and Ghostty
## log in method
- QR code login, user pulls out phone to scan QR code and sign into discord
## features
- support a compact bento box layout, with servers on the bottom left, personal dms and groups at the top left, chat in the middle, and members on the far right, note that as the window shrinks maintaining the chat is crucial. We do not care about gifs or any other extraneious elements, the goal is a simple chat and voice chat. 
- for voice chat, when you join a chat the members inside the chat will appear on the right side as well, replacing the normal panel for all members of the server, the text chat remains visible, and a toggle for swapping between vc members and the server members. 
- mic and speaker selection shall be a sub-menu that is accessbile via a hot key, and will be a rotational, just arrow keys to go through and select things.
- tab to navigate between different boxes in the bento layout, arrow keys and enter to select differing elements.


before starting repeat back in your own words what your objective is, and await operator approval.

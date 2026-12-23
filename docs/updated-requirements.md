# updated requirements


-[x]Navigation Issues
-[x]image and gif support
-[x]search bar
-[x]state persistence
-[x]audio levels via a submenu

## nav issues
the current setup and keybinds do not work - modify for this acceptance criteria
- change the tab system for swapping bento boxes to shift + arrow keys in the left and right direction to change boxes in a more controlled manner
- generally speaking change the current hot keys such that the modifier key does not perform an action on its own - and change the modifier key to shift. VC functions may remain on modifier keys but it must be such that hitting shift does not change the bento box while using it. in essence, shift itself must ONLY be modifier, and cannot perform an action on its own
- a search bar of some sort would be nice, for filtering the current bento box selected, and it shall be called via shift+s which allows for the user to search via a pop up box, and look at what they are trying to find
- we need an audio indicator in chat for both operators to validate they have functional audio and that others have functional audio
  - summarized, nav needs to be updated to be shift + arrow keys, and the majority of functions shall remain shift + regular keys. 
## image and gif support
- add image and gif support - have it toggled off by default, and enable them via shift + p

## state persistence
closing the TUI resets the state such that when it is re=opened it is in a different chat or a base state. change this to resume to the previously used placement 


## audio levels via a submenu

add a submenu which we can access via shift + O to modify audio levels as the current setup is max input volume and max output volume

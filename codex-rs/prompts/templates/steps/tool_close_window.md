## close_window(bundle_id)

### What it does

Closes an application's focused window, or its main window if it has no focused window, without quitting the application.

### When to use

- When closing the application's focused or main window fulfills the user's entire request.
- Do not use it to quit an application, close a tab, dialog, or specific non-focused window, or as a setup or cleanup step for another action.
- Call it directly without foregrounding the application.

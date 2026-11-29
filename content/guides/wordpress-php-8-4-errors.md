---
title: WordPress PHP 8.4 errors: what each message means
description: The messages WordPress sites log after moving to PHP 8.4, what each one means, whether it can break your site, and who needs to fix it.
h1: WordPress errors after switching to PHP 8.4: what each message means
updated: 2026-11-29
---

**Short answer:** most messages that appear after a move to PHP 8.4 start with **"Deprecated:"**. They are warnings, the code still runs, and they don't break your site. The messages that matter are the ones that start with **"Fatal error:"**, or a screen saying "There has been a critical error on this website". Those stop a page from working. This guide lists the messages you are most likely to see, what each one means, and what to do.

Everything here comes from the PHP project's migration guides ([8.1](https://www.php.net/manual/en/migration81.php), [8.2](https://www.php.net/manual/en/migration82.php), [8.4](https://www.php.net/manual/en/migration84.php)) and the [WordPress debugging guide](https://developer.wordpress.org/advanced-administration/debug/debug-wordpress/). For the full list of PHP 8.3, 8.4 and 8.5 changes, see [what changed in PHP 8.3, 8.4 and 8.5](/guides/php-8-4-changes-wordpress/).

## First: where to see the messages

Live sites should not show PHP messages to visitors. To read them, turn on logging in `wp-config.php` (the file in your site's main folder), as described in the [WordPress debugging guide](https://developer.wordpress.org/advanced-administration/debug/debug-wordpress/):

- `define( 'WP_DEBUG', true );` turns on debug mode.
- `define( 'WP_DEBUG_LOG', true );` writes messages to `wp-content/debug.log`.
- `define( 'WP_DEBUG_DISPLAY', false );` keeps them off the screen.

WordPress only logs what happens after you turn this on, so visit the pages and use the features you want to test. When you are done, set `WP_DEBUG` back to `false` and delete `debug.log`. The file can contain file paths and other details you don't want to be public, and on many servers files in `wp-content` can be opened from the web.

If the site already shows "There has been a critical error on this website", WordPress usually emails the site's admin address a [recovery mode](https://wordpress.org/documentation/article/recovery-mode/) link. It lets you log in with the failing plugin or theme paused, and the email names it.

## How to read a message

A typical line looks like this:

*PHP Deprecated: Creation of dynamic property Example_Widget::$title is deprecated in /var/www/html/wp-content/plugins/example-plugin/includes/widget.php on line 42*

- **The first word** is the level. "Deprecated" = still runs. "Warning" = something went wrong, but PHP carried on. "Fatal error" = PHP stopped that request.
- **The middle** is what PHP is complaining about. Look it up in the list below.
- **The path** tells you who has to fix it. `wp-content/plugins/example-plugin/` means the plugin in the folder `example-plugin`. `wp-content/themes/...` means a theme. `wp-includes/` or `wp-admin/` means WordPress itself, which is fixed by updating WordPress, or the message is caused by a plugin passing bad data into a WordPress function. Look at the lines just before it in the log.

You don't need to fix code yourself. The useful thing is knowing *which* plugin or theme a message comes from and whether it is a warning or an error.

## Messages new in PHP 8.4

### "Implicitly marking parameter $... as nullable is deprecated"

Full text: *Implicitly marking parameter $args as nullable is deprecated, the explicit nullable type must be used instead.*

- **Level:** deprecated. The code still runs.
- **What it means:** the plugin declares a typed parameter with a default of `null`, such as `array $args = null`. PHP 8.4 wants this written as `?array $args = null`.
- **What to do:** update the plugin. It is one of the PHP 8.4 messages people report most often in plugin support forums, and the fix is mechanical, so check whether a newer version already has it. If the latest version still logs it, tell the author, quoting the file and line.

### "Constant E_STRICT is deprecated"

- **Level:** deprecated.
- **What it means:** PHP 8.4 removed the `E_STRICT` error level, and the constant only remains for old code. Code like `error_reporting( E_ALL & ~E_STRICT )` triggers it.
- **What to do:** update the plugin. The fix for the author is to delete `E_STRICT` from the expression; it no longer does anything.

### Passing `E_USER_ERROR` to `trigger_error()` is deprecated

- **Level:** deprecated.
- **What it means:** the plugin reports its own errors in a way PHP 8.4 discourages. PHP's notes say to throw an exception or exit instead.
- **What to do:** update the plugin; report it if the newest version still does this.

### A named function "is deprecated" (for example `xml_set_object()`, `lcg_value()`, `mysqli_ping()`)

- **Level:** deprecated.
- **What it means:** PHP 8.4 deprecated a number of functions and calling styles. The ones most likely in WordPress plugins are `xml_set_object()` (XML parsing), `lcg_value()` (random numbers) and `mysqli_ping()`, `mysqli_kill()` and `mysqli_refresh()` (direct database calls). The full list is in [PHP 8.4 deprecated features](https://www.php.net/manual/en/migration84.deprecated.php).
- **What to do:** update the plugin, then report it if it persists.

### "Call to undefined function imap_open()" (or another `imap_` or `pspell_` function)

- **Level:** fatal error. The feature stops working.
- **What it means:** PHP 8.4 moved the IMAP, pspell, OCI8 and PDO_OCI extensions out of the standard PHP build and into PECL, PHP's separate extension repository. If your host's PHP 8.4 doesn't include IMAP, any plugin feature that reads a mailbox (support tickets from email, post by email, bounce handling) fails.
- **What to do:** ask your host whether they offer the IMAP extension for PHP 8.4. If not, stay on PHP 8.3 for now, or check whether the plugin offers another way to fetch mail. Well-written plugins check with `function_exists()` first and show a notice instead of failing.

## Messages from older PHP versions that you still see on 8.4

If your site skipped a version or two, PHP 8.4 also shows everything that changed in 8.1, 8.2 and 8.3. These are often the bulk of the log.

### "Creation of dynamic property ... is deprecated" (PHP 8.2)

- **Level:** deprecated. Still runs on 8.4 and 8.5.
- **What it means:** the plugin stores data on an object under a name its class never declared.
- **What to do:** update the plugin. The full explanation and the fix for authors are in [Fix "Creation of dynamic property is deprecated"](/guides/fix-creation-of-dynamic-property-deprecated/).

### "Passing null to parameter #1 ($string) of type string is deprecated" (PHP 8.1)

Example: *strlen(): Passing null to parameter #1 ($string) of type string is deprecated.*

- **Level:** deprecated.
- **What it means:** code passed `null` to a built-in PHP function that expects text or a number. Before PHP 8.1 this was silently treated as an empty value ([PHP 8.1 deprecated features](https://www.php.net/manual/en/migration81.deprecated.php)).
- **What to do:** the function named first (`strlen()`, `strpos()`, `str_replace()`, `trim()` and so on) is a PHP function, not the culprit. The path at the end of the line, or the lines just before it, show which plugin made the call. Update that plugin.

### "Return type of ... should either be compatible with ..., or the #[\ReturnTypeWillChange] attribute should be used" (PHP 8.1)

- **Level:** deprecated.
- **What it means:** a class in the plugin extends a built-in PHP class or interface (often `ArrayAccess`, `Iterator`, `Countable` or `JsonSerializable`) without declaring the return types PHP 8.1 expects ([PHP 8.1 backward-incompatible changes](https://www.php.net/manual/en/migration81.incompatible.php)).
- **What to do:** update the plugin. These messages are often in bundled libraries (`vendor/` folders), so an update to the library inside the plugin fixes them.

### "Call to undefined function create_function()" or "each()" (PHP 8.0)

- **Level:** fatal error.
- **What it means:** PHP 8.0 removed these functions ([PHP 8.0 backward-incompatible changes](https://www.php.net/manual/en/migration80.incompatible.php)). The code was written for PHP 7 or older and has not been updated since.
- **What to do:** update the plugin. If the newest version still has this, it is a strong sign the plugin is no longer maintained; plan to replace it. Old copies of libraries bundled inside plugins are a common source: see [hidden libraries and PHP upgrades](/guides/hidden-libraries-php-upgrades/).

### "Array and string offset access syntax with curly braces is no longer supported" (PHP 8.0)

- **Level:** fatal error, raised as soon as PHP loads the file.
- **What it means:** the code uses `$text{0}` instead of `$text[0]`. PHP 8.0 removed the curly-brace form.
- **What to do:** same as above. Because this happens when the file loads, it often breaks the whole site rather than one feature.

## "There has been a critical error on this website"

This is WordPress's generic message for a fatal error. It doesn't say which plugin caused it, but the recovery mode email does, and so does `debug.log` once logging is on. The usual order:

1. If your hosting panel lets you choose the PHP version, switch back to the version you had. Your site works again while you investigate.
2. Use the recovery mode link to log in, or rename the plugin's folder in `wp-content/plugins/` over SFTP or your host's file manager to deactivate it.
3. Update the plugin, then switch PHP up again on a staging copy first.

The full checklist is in [how to upgrade PHP on WordPress safely](/guides/upgrade-php-wordpress-safely/).

## Check before you switch, not after

Every message above comes from code that can be read before you upgrade. You can look up any public plugin in our [plugin results](/plugins/), which list each finding for PHP 8.3, 8.4 and 8.5 with the file and line, or [get the free LeapCheck plugin](/get/) to check everything installed on your site in one list. It is a static scan, so it can be wrong in both directions; test the features you rely on as well.

## Frequently asked questions

### My log is full of "Deprecated" lines. Is my site broken?

No. Deprecated means the code still runs on this PHP version. It is a heads-up that a future PHP version may remove the feature. Keep messages logged rather than displayed, update your plugins, and report the ones that stay.

### Should I go back to PHP 8.3?

Only if you see fatal errors you can't fix by updating, or a feature you need (such as IMAP mail fetching) doesn't work on your host's PHP 8.4. PHP 8.3 has security support until 31 December 2027 ([supported versions](https://www.php.net/supported-versions.php)), so it is a reasonable place to wait. Deprecation messages alone are not a reason to go back.

### Can I just hide the messages?

Setting `WP_DEBUG_DISPLAY` to `false` (or leaving `WP_DEBUG` off) stops them showing on screen, which is the right setting for a live site. It doesn't fix anything. If a plugin writes thousands of lines per hour, the log can grow large, so keep an eye on its size while logging is on.

### The message points to wp-includes. Is WordPress broken?

Usually not. WordPress publishes which PHP versions each release supports, including PHP 8.4 for recent releases, on the [PHP compatibility and WordPress versions](https://make.wordpress.org/core/handbook/references/php-compatibility-and-wordpress-versions/) page. A message inside `wp-includes` is often caused by a plugin passing `null` or the wrong type into a WordPress function. Update WordPress first; if the message stays, look at the log lines just before it for a plugin path.

---
title: Fix "Creation of dynamic property is deprecated" in WordPress
description: What the PHP 8.2 message "Creation of dynamic property ... is deprecated" means, whether it breaks your WordPress site, and how plugin authors fix it.
h1: Fix "Deprecated: Creation of dynamic property" in WordPress
updated: 2026-11-29
---

**Short answer:** this message is a **deprecation warning**, not an error. Your site keeps working on PHP 8.2, 8.3, 8.4 and 8.5. It means a plugin or theme stores data on an object under a property name its class never declared. Site owners fix it by updating the plugin or theme named in the file path. Developers fix it by declaring the property, or, where a class really needs arbitrary properties, by adding the `#[\AllowDynamicProperties]` attribute.

The rule comes from PHP 8.2: *"The creation of dynamic properties is deprecated, unless the class opts in by using the #[\AllowDynamicProperties] attribute"* ([PHP 8.2 deprecated features](https://www.php.net/manual/en/migration82.deprecated.php)).

## What the message looks like

*Deprecated: Creation of dynamic property Example_Widget::$title is deprecated in /wp-content/plugins/example-plugin/includes/widget.php on line 42*

Three parts matter:

- `Example_Widget` is the class (the piece of code) that did it.
- `$title` is the property name it tried to create.
- The path shows **who** has to fix it. Here it is the plugin in the folder `wp-content/plugins/example-plugin/`. A path in `wp-content/themes/` means a theme.

## Does it break my site?

No, not on any PHP version released so far. PHP still creates the property and the code works as before. The message only tells developers that this style of code is on its way out.

Two things are still worth knowing:

- **It may become an error in a future major version.** The PHP RFC that introduced the deprecation plans for dynamic properties to throw an `Error` in PHP 9.0 ([RFC: Deprecate dynamic properties](https://wiki.php.net/rfc/deprecate_dynamic_properties)). PHP 9.0 has no release date, so this is not urgent, but code that logs this message today will need a fix eventually.
- **On a live site, visitors should never see it.** If the message appears on your pages, PHP messages are being displayed. Switch that off (next section).

## For site owners: what to do

1. **Stop the message showing on screen.** In `wp-config.php`, make sure `WP_DEBUG` is `false`, or if you are debugging, that `WP_DEBUG_DISPLAY` is `false` and `WP_DEBUG_LOG` is `true`. The [WordPress debugging guide](https://developer.wordpress.org/advanced-administration/debug/debug-wordpress/) explains each setting. Some hosts also have a "display errors" switch in their PHP settings.
2. **Find the plugin or theme** from the path in the message.
3. **Update it.** PHP 8.2 came out in December 2022, so maintained plugins have had time to fix this; check the changelog for PHP 8.2 fixes.
4. **If the latest version still logs it, tell the author.** Use the Support tab on the plugin's WordPress.org page and paste the full message. It is a quick fix for them.
5. **Don't delay your PHP upgrade because of it.** It is a warning. What should make you wait is a "Fatal error"; see [WordPress PHP 8.4 errors explained](/guides/wordpress-php-8-4-errors/).

If the path points into a folder like `vendor/` or `lib/` inside the plugin, the message comes from a library the plugin bundles. The author fixes it by updating that library. See [hidden libraries and PHP upgrades](/guides/hidden-libraries-php-upgrades/).

## For developers: how to fix it

The PHP manual lists what is **not** affected: `stdClass` objects, classes with `__get()` and `__set()` magic methods, and classes that opt in with the attribute ([PHP 8.2 deprecated features](https://www.php.net/manual/en/migration82.deprecated.php)). That gives four fixes, from best to last resort.

### 1. Declare the property (best fix)

If the class always uses `$title`, declare it in the class body: `public $title;` (or `protected`, or `private`, with a type if you like, such as `public string $title = '';`). This is the right fix in almost every case. It also makes the code easier to read and lets editors and static analysis tools help you.

Watch for typos. A dynamic property is sometimes a bug: `$this->titel = $value;` silently creates a new property instead of setting `$title`. The deprecation message is how PHP now points that out.

### 2. Use an array for open-ended data

If the class stores a variable set of keys (settings, metadata, values from an API), keep them in one declared array, for example `private array $data = [];`, and read and write `$this->data['color']`.

### 3. Add `__get()` and `__set()` methods

If outside code already sets arbitrary properties on your objects and you can't change that code, add `__get()`, `__set()`, `__isset()` and `__unset()` methods that store the values in a private array. PHP doesn't log the deprecation for classes that handle property access this way.

### 4. Add `#[\AllowDynamicProperties]` (last resort)

Put `#[\AllowDynamicProperties]` on the line directly above the `class` keyword. The class and its child classes may then create dynamic properties without a notice ([AllowDynamicProperties in the PHP manual](https://www.php.net/manual/en/class.allowdynamicproperties.php)).

- It is safe on old PHP versions. Before PHP 8.0, a line that starts with `#` is a comment, so PHP 7 ignores it.
- It is a stop-gap. It keeps today's behaviour, and the class will need real changes if PHP removes dynamic properties completely.
- WordPress core used this attribute as a first step for its own classes when it prepared for PHP 8.2 ([Trac ticket 56034](https://core.trac.wordpress.org/ticket/56034), [changeset 54133](https://core.trac.wordpress.org/changeset/54133)), with declaring properties as the longer-term plan.

### What about classes that extend a WordPress or third-party class?

The attribute is inherited by child classes, so if a parent class already has `#[\AllowDynamicProperties]`, extending it doesn't log the message. If the parent doesn't have it, declare the properties in your own class. Don't edit the parent class inside WordPress core or someone else's library; your change is lost at the next update.

## Why it is hard to spot before upgrading

Whether a property counts as "dynamic" depends on the class and all its parents, and often on values that only exist when the code runs. That makes this message harder to find by reading code alone than, say, a removed function. The most reliable way to find every case is your own log: switch a staging copy of your site to PHP 8.2 or newer, turn on `WP_DEBUG_LOG`, use the site's features, and read `wp-content/debug.log`.

For everything else that changes in PHP 8.3, 8.4 and 8.5, our [plugin results](/plugins/) list findings per plugin with file and line, and [what changed in PHP 8.3, 8.4 and 8.5](/guides/php-8-4-changes-wordpress/) explains the common ones.

## Frequently asked questions

### Is "Creation of dynamic property" an error in PHP 8.4 or 8.5?

No. It is still a deprecation in PHP 8.3, 8.4 and 8.5. Check the [PHP migration guides](https://www.php.net/manual/en/appendices.php) for each new release to see whether that changes.

### Can I hide the message without changing the plugin?

Yes: don't display PHP messages on a live site (`WP_DEBUG_DISPLAY` set to `false`). The message is then only written to the log, if logging is on. That doesn't fix the code, so still update the plugin or report it.

### Should I add `#[\AllowDynamicProperties]` to a plugin I didn't write?

It is better not to. The change is lost when the plugin updates, and you take on maintaining your own copy. Report the message to the author instead. Plugins in the WordPress.org directory are GPL-licensed, so you are allowed to change them; if you do, send the fix to the author as well.

### Does this affect `stdClass` objects, such as data from `json_decode()`?

No. `stdClass` allows dynamic properties, so objects returned by `json_decode()` or cast with `(object)` are not affected.

# The phpxe-desktop guide (an xepress content pack)

The whole guide to phpxe-desktop, 28 chapters in seven parts with a tutorial, as content you import into an
[xepress](https://github.com/acidtumbleweed/xepress) site. It uses xepress's built-in **Reference** theme (a contents
tree, an outline, callouts, copy buttons on code).

## Import it

**In the admin** (Admin → Tools → Import & export): zip this folder's contents and upload the .zip.

```bash
cd guide && zip -r ../phpxe-desktop-guide.zip . -x README.md
```

**From the command line**, on the server (as the web server's user):

```bash
php bin/xepress content import /path/to/phpxe-desktop/guide --dry-run
php bin/xepress content import /path/to/phpxe-desktop/guide
```

**As a content pack** the installer and Admin → Tools list: copy the folder to `content/phpxe-desktop-guide/` in the
xepress checkout.

The file also switches the site to the Reference theme, sets the site's title and replaces the menu. On a site that
already has its own look, untick **Site settings**, **Theme** and **Replace the menu** in the import's second step:
the articles and categories still come in, under the category "The phpxe-desktop guide".

## Layout

- `content.json`: site, theme, categories, pages, articles and menu (format: xepress's docs/CONTENT.md).
- `articles/NN-*.md`: the chapters, in reading order.
- `pages/`: the Get it page.
- `media/`: pictures (`media:<key>` in the Markdown).

The tutorial's finished app is `examples/todo`.

<div style="float: left;margin-right:10pt;">

![](assets/app_icon_256.png){width=256}

</div>

# PumaPDF User Guide

**Version 1.3.0**

PumaPDF is a cross-platform PDF viewer and editor for Linux, macOS, and Windows. View documents with page thumbnails and a contact sheet; select, copy and find text; fill in forms; add, move and edit text and signatures; redact information so it cannot be recovered; print; export pages as images (PNG, JPEG, TIFF, and HEIC or JPEG 2000 on macOS) or the whole document as Markdown; and build documents by inserting PDFs and images, reordering, rotating, splitting, extracting and removing pages. Recognize the text of scanned pages so it can be selected and searched. Every edit can be undone. Optional AI tools clean up exported text and read tables, formulas and scanned pages.

---

<div style="clear: left;">

## Table of Contents

- [Getting Started](#getting-started)
- [The Main Window](#the-main-window)
- [Menus](#menus)
- [Features](#features)
- [File Locations](#file-locations)
- [Platform Support](#platform-support)
- [Troubleshooting](#troubleshooting)
- [License Key](#license-key)
- [License](#license)

---

## Getting Started

When you launch PumaPDF, it shows an empty window with an **Open…** button. Click it, or choose **File > Open…** (**Cmd+O** on macOS, **Ctrl+O** on Windows and Linux), and pick a PDF. The document opens at **Fit Width**, so the widest page fills the window.

Each PDF has its own window, with its own pages, tools, marks and undo history. **Open…** uses the current window when it is empty and opens a new window otherwise; you can pick several files at once. **File > New Window** (**Ctrl/Cmd+Alt/Option+N**) opens an empty window. **Close** (**Ctrl/Cmd+W**) closes the window, or, in the last window, just the document. Settings are shared by all windows.

PumaPDF is also listed as an app for PDFs: choose it from **Open With** in Finder or Explorer, or in your file manager on Linux. Drag PDFs onto the app icon (the Dock or Finder icon on macOS, the program icon on Windows) to open them, each in its own window. An empty window opens a PDF dropped on it too. To make PumaPDF the app that opens every PDF, use **Get Info > Open with > Change All…** in Finder, or the Default apps settings on Windows.

You can also open a PDF from the command line:

```bash
pumapdf-gui ~/Documents/report.pdf
```

---

## The Main Window

![The main window](assets/main_window.png)

### The Toolbar

Every button shows a tooltip with its name and shortcut. Push buttons flash in the highlight color when pressed; mode buttons stay highlighted while they are on.

| Control | What it does |
|---------|--------------|
| **Open** (folder) | Opens one or more PDFs, each in its own window (the current window is used when it is empty). |
| **Save** (floppy disk) | Saves the open document. It is active only when there are unsaved changes. |
| **Previous** and **Next** (chevrons) | Go to the previous and next page. |
| **Page N of M** | The current page, which is the page at the top part of the view. Double-click it to type a page number to go to (also **View > Go to Page…**, **Ctrl/Cmd+Shift+N**). |
| **Zoom Out**, **Zoom In** (magnifiers) and the percentage | Zoom out and in. 100% shows a page at its printed size on a 96 DPI screen. |
| **Fit Width** | Zooms so the widest page fills the window, and keeps it fitted when you resize the window. Zooming out or in turns it off. |
| **Actual Size** (magnifier with a 1) | Zooms to 100%. It is highlighted only while the view is at 100%. |
| **Rotate Left** and **Rotate Right** (circular arrows) | Turn the pages selected in the thumbnails a quarter turn counter-clockwise or clockwise; press again to keep turning. They are available when at least one page is selected. Each turn can be undone. |
| The eight mode buttons | Choose what a drag or click on a page does: **Interact** (pointing hand), **Select Object** (arrow), **Select Text** (dotted rectangle), **Select Text Along Lines** (AB and an I-beam), **Add Text** (ABC), **Sign**, **Redact Area** (gray box) and **Redact Text Lines** (black bars). See [Page Tools](#page-tools). |
| **Print** (printer) | Prints the document. See [Printing](#printing). |

Export Pages as Images, Split and Remove Pages are in the **File** and **Pages** menus.

### The Page Thumbnails

The column on the left shows a thumbnail of every page. The current page has a light background, and selected pages are highlighted.

- **Click** a thumbnail to go to that page and select it.
- **Cmd-click** (macOS) or **Ctrl-click** (Windows and Linux) adds a page to the selection or removes it.
- **Shift-click** selects every page from the last clicked page to this one.
- **Drag** a thumbnail up or down to move the selected pages: a line shows where they go. Dragging a page that is not selected moves just that page. Each move can be undone; bookmarks, links and form fields stay with their pages.

The page tools start with the selected pages filled in.

**View > Contact Sheet** (**Ctrl/Cmd+Shift+C**) shows every page as a small picture in a grid, numbered below. Selecting works as in the thumbnail column (click, Cmd/Ctrl-click to add or remove a page, Shift-click for a range), and dragging moves the selected pages: a bar shows the gap they go into. Double-click a page to close the sheet and go to it; **Done** closes it.

### The Page View

Pages are shown one below the other. Scroll with the mouse wheel, the trackpad or the scroll bars, or use the keyboard:

| Key | Action |
|-----|--------|
| **Page Down** or **Space** | Scroll down one screen |
| **Page Up** | Scroll up one screen |
| **Down Arrow** and **Up Arrow** | Scroll a little |
| **Right Arrow** and **Left Arrow** | Next and previous page |
| **Home** and **End** | First and last page |

### The Status Bar

The bar at the bottom shows the page count and the result of the last operation, such as "Exported 11 PNG files to …".

---

## Menus

PumaPDF uses a native application menu. On macOS the application menu is named **PumaPDF**. On Windows and Linux, About is in the **Help** menu, and Settings and Quit are in the **File** menu.

| Menu | Items |
|------|-------|
| **PumaPDF** (macOS) | About PumaPDF, Settings… (**Cmd+,**), Quit |
| **File** | New (**Ctrl/Cmd+N**), New Window (**Ctrl/Cmd+Alt/Option+N**), Open… (**Ctrl/Cmd+O**), Save (**Ctrl/Cmd+S**), Save As… (**Ctrl/Cmd+Shift+S**), Close (**Ctrl/Cmd+W**), Export Pages as Images… (**Ctrl/Cmd+E**), Export as Markdown… (**Ctrl/Cmd+Shift+E**), Print… (**Ctrl/Cmd+P**). On Windows and Linux also Settings… and Quit (**Ctrl+Q**). |
| **Edit** | Undo (**Ctrl/Cmd+Z**), Redo (**Ctrl/Cmd+Shift+Z**), Cut (**Ctrl/Cmd+X**), Copy (**Ctrl/Cmd+C**), Paste (**Ctrl/Cmd+V**). In **Select Object** mode they cut, copy and paste added text and signatures (a paste over an existing object steps down and right). With **Select** or **I-Beam**, only **Copy** is available and copies the selected text. In the other modes they are off, except in dialogs, where they edit the text fields. Find… (**Ctrl/Cmd+F**), Find Next (**Ctrl/Cmd+G**), Find Previous (**Ctrl/Cmd+Shift+G**) |
| **Pages** | Import After Page N… or Import at End… (**Ctrl/Cmd+I**), Rotate Left (**Ctrl/Cmd+L**), Rotate Right (**Ctrl/Cmd+R**), Remove Pages… (**Ctrl/Cmd+Backspace**), Extract Pages to New PDF…, Split Document… |
| **Tools** | The modes in toolbar order: Interact (**Ctrl/Cmd+8**), Select Object (**Ctrl/Cmd+1**), Select Text (**Ctrl/Cmd+2**), Select Text Along Lines (**Ctrl/Cmd+3**), Add Text (**Ctrl/Cmd+4**), Signatures… (**Ctrl/Cmd+5**), Redact Area (**Ctrl/Cmd+6**), Redact Text Lines (**Ctrl/Cmd+7**). Then Fill Form…, Recognize Text (OCR)…, Mark Selection for Redaction (**Alt/Option+Backspace**), Mark All Search Results for Redaction, Clear Redaction Marks, and the AI tools for a selected region |
| **View** | Contact Sheet (**Ctrl/Cmd+Shift+C**), Go to Page… (**Ctrl/Cmd+Shift+N**), Zoom In (**Ctrl/Cmd++**), Zoom Out (**Ctrl/Cmd+-**), Actual Size (**Ctrl/Cmd+0**), Fit Width (**Ctrl/Cmd+9**), First Page, Previous Page, Next Page, Last Page |
| **Window** | Minimize (**Ctrl/Cmd+M**), Zoom, Next Window (**Ctrl/Cmd+`**), Previous Window (**Ctrl/Cmd+Shift+`**), then the open windows; choose one to bring it to the front. |
| **Help** | License Key…. On Windows and Linux also About PumaPDF. |

---

## Features

### Page Ranges

The page tools ask for pages as a page range. Page numbers start at 1, and parts are separated by commas:

| You type | Pages (in a 10-page document) |
|----------|-------------------------------|
| `3` | 3 |
| `1-3,5` | 1, 2, 3 and 5 |
| `8-` | 8, 9 and 10 |
| `-2` | 1 and 2 |
| `all`, or nothing | every page |

If a range is wrong, for example a page that does not exist, the dialog says so and stays open.

### Exporting Pages as Images

![Export Pages as Images](assets/export_png_dialog.png)

1. Choose **File > Export Pages as Images…**.
2. Enter the pages and the resolution in dots per inch (18 to 1200). 150 DPI suits the screen, 300 DPI suits printing.
3. Choose the **Format**: PNG, JPEG (quality 90) or TIFF, and on macOS also HEIC and JPEG 2000 (written by macOS). PumaPDF remembers the resolution and format you used last.
4. Click **Export…** and choose a folder.

Each page is saved as `<document>-p001.png`, `<document>-p002.png` and so on (`.jpg`, `.tif`, `.heic` or `.jp2` for the other formats), numbered by its page number in the document. Form fields and annotations are included, on a white background.

### Splitting a Document

![Split Document](assets/split_dialog.png)

1. Choose **Pages > Split Document…**.
2. Choose how to split:
   - **Every N pages**: each file gets N pages, and the last file gets what is left. With 1, every page becomes its own PDF.
   - **At page ranges**: one file per range, with ranges separated by semicolons, for example `1-3; 4-9; 10-`. For a 10-page document, `5; 6-` (or `1-5; 6-10`) makes two files split after page 5, and `1-2; 5; 8-` makes three files and leaves out pages 3, 4, 6 and 7.
3. Click **Split…** and choose a folder.

The parts are saved as `<document>-part01.pdf`, `<document>-part02.pdf` and so on. The open document is not changed.

### Reordering Pages

Choose **Pages > Reorder Pages…** and type the new order, using every page once: `3,1,2`, `4-6,1-3` or `reverse`. The word `rest` stands for the pages you did not name, so `5,rest` moves page 5 to the front. With pages selected, the box starts with `<selection>,rest`. You can also drag thumbnails. Reordering is one undo step; save to keep it.

### Merging PDFs

**Pages > Merge PDFs into New File…** asks for two or more PDFs (they are joined in the order chosen) and where to save the result. The open document is not changed. To add files to the open document, use **Pages > Import**.

### Extracting Pages to a New PDF

Choose **Pages > Extract Pages to New PDF…**, enter the pages and choose where to save. The pages are copied in the order you give, so `3,1` puts page 3 first, and a page can be listed more than once. The open document is not changed.

### Adding Pages and Building a New PDF

Drag PDFs or images from the desktop onto the page thumbnails. A line between the thumbnails shows where they go; drop and the pages are inserted there, in the order of the files, and selected. Images (PNG, JPEG, TIFF, JPEG 2000, and HEIC on macOS) each become a page: at their own size when the file gives a resolution, otherwise fitted to a Letter page. Each drop can be undone. On Linux the line cannot follow the pointer, so the files go after the selected pages, or at the end.

**Pages > Import After Page N…** (**Ctrl/Cmd+I**) does the same from a file chooser: pick one or more PDFs and images, and they go in after the last selected page, or at the end when no page is selected (the menu item then reads **Import at End…**).

**File > New** (**Ctrl/Cmd+N**) starts an empty document, in a new window when the current one shows a document. Drop files on its thumbnail column to add pages, then save. Dropping files on an empty window opens a single PDF, or starts a new document with the files.

### Removing Pages

1. Select the pages in the thumbnails, or note their numbers.
2. Choose **Pages > Remove Pages…**, and check the pages.
3. Click **Remove**.

The pages are removed from the open document, and the title bar shows **Edited**. Choose **File > Save** to replace the file, or **File > Save As…** to keep the original. A PDF needs at least one page, so PumaPDF does not remove every page.

### Printing from the Command Line

`pumapdf printers` lists the printers, with `*` before the default one. `pumapdf print` sends pages to a printer:

```bash
pumapdf printers
pumapdf print report.pdf                          # whole file, default printer
pumapdf print report.pdf -P Office_Laser -p 1-3 -n 2 --duplex long --gray
```

| Option | Meaning |
|--------|---------|
| `-P`, `--printer` | Printer name, as shown by `pumapdf printers` |
| `-p`, `--pages` | Pages to print, such as `1-3,5` (default: all) |
| `-n`, `--copies` | Number of copies |
| `--duplex long\|short` | Print on both sides, flipping on the long or short edge |
| `--gray` | Print in grayscale |
| `--actual-size` | Do not scale pages to fit the paper |

On macOS and Linux this needs CUPS (`lp` and `lpstat`), and any error from `lp` is shown as is. On Windows the pages are drawn through the printer driver.

### Page Tools

The eight mode buttons (and the **Tools** menu, **Ctrl/Cmd+1** to **7** in toolbar order, and **Ctrl/Cmd+8** for Interact) choose what happens when you drag or click on a page. One mode is on at a time and stays on until you choose another; switching clears the selection of the previous mode. Redaction marks stay until you clear or apply them.

| Mode | A click or drag on the page |
|------|-----------------------------|
| **Interact** | Follows links and fills in form fields (see [Links and Forms](#links-and-forms)) |
| **Select Object** | Selects and moves added text and signatures (see [Moving and Editing Added Text and Signatures](#moving-and-editing-added-text-and-signatures)) |
| **Select Text** | Selects the text inside a rectangle |
| **Select Text Along Lines** | Selects text line by line, like a text editor |
| **Add Text** | Adds text where you click |
| **Sign** | Places a signature |
| **Redact Area** | Marks rectangles for redaction |
| **Redact Text Lines** | Marks the text you drag over for redaction, line by line |

### Undo and Redo

**Edit > Undo** (**Ctrl/Cmd+Z**) and **Redo** (**Ctrl/Cmd+Shift+Z**) step through the last 20 changes to the document: added, moved, edited, pasted or deleted text and signatures, filled forms, inserted, moved, rotated and removed pages, and redaction marks. Undoing back to the saved state clears the "Edited" mark. Each window has its own history.

### Selecting and Copying Text

With **Select Text**, drag a box over the text you want. With **Select Text Along Lines**, press on a character and drag: the text from there to the pointer is highlighted as you drag, following the lines. The status bar shows how many characters are selected. Choose **Edit > Copy** (**Cmd+C** or **Ctrl+C**) to copy them. Text is copied in reading order, top to bottom and left to right. Click on the page to clear the selection.

The selection is also what the AI tools and **Mark Selection for Redaction** (**Alt/Option+Backspace**) work on (see [AI Tools](#ai-tools)).

### Finding Text

Choose **Edit > Find…** (**Cmd+F** or **Ctrl+F**), type the text and press **Return**. Every match is highlighted in yellow and the current one in orange; the bar shows "2 of 7". Use **◀** and **▶**, or **Find Next** and **Find Previous**, to move between matches. The page thumbnails show only the pages that have a match, and the page of the current match is selected and scrolled into view there. Case is ignored. **Done** closes the bar, removes the highlights and brings every thumbnail back.

### Adding Text

Choose **Add Text**, then click where the text should start. Type the text (press **Return** for a new line), pick the font, size in points and color as six hex digits (`000000` is black), and click **Add**. The text becomes part of the page when you save.

### Moving and Editing Added Text and Signatures

Choose **Select Object** and click text or a signature you added; a box in the highlight color shows the selection.

- **Drag** it to move it on its page. Objects cannot be dragged to another page; use **Cut** and **Paste** for that.
- **Double-click** added text to change its text, font, size or color.
- **Cut** (**Ctrl/Cmd+X**), **Backspace** or **Delete** removes it. **Copy** (**Ctrl/Cmd+C**) copies it.
- **Paste** (**Ctrl/Cmd+V**) puts it on the current page at the same position; a copy pasted over an existing object steps down and right. You can paste into another window.

Only text and signatures added with PumaPDF 1.1 or later can be selected; the original content of a PDF cannot be moved.

### Signatures

Choose **Sign** or **Tools > Signatures…**.

1. Click **Import from Image…** and choose a scan or photo of your signature on white paper (PNG or JPEG). PumaPDF makes the white background transparent and trims the edges. Type a name first if you keep several signatures.
2. Click **Place** next to the signature you want.
3. Drag a box on the page where it should go, or click to place it at a standard size. The signature keeps its proportions inside the box.

Signatures are saved in your settings folder (see [File Locations](#file-locations)) and are available for every document. This places an image of your signature; it is not a cryptographic digital signature.

### Filling Forms

Choose **Tools > Fill Form…**. The dialog lists every field with its page: type in text fields, tick checkboxes, and pick choices and radio buttons from the lists. Click **Apply**, then save. Tick **Flatten** to draw the values into the page and remove the fields, so they can no longer be changed. Read-only fields, signature fields and buttons are shown but cannot be changed. XFA forms and form scripts are not supported.

A PDF without fields can still be filled in with [Adding Text](#adding-text).

### Links and Forms

Choose **Interact** (the pointing hand, **Ctrl/Cmd+8**) to use a PDF the way it was made to be used. The pointer turns into a hand over a link or a form field.

- **Links:** a click on a web link opens it in your browser (only `http` and `https` addresses are opened). A link to another page of the document scrolls to that page.
- **Checkboxes and radio buttons:** click to switch a checkbox on or off, or to choose a radio button.
- **Text fields and choice lists:** click the field, type in the box that opens (or pick a choice), and click **OK**.

Each change is one step you can undo, and **Save** keeps it. Read-only fields, signature fields and buttons do nothing. To see every field at once, use **Tools > Fill Form…**.

### Redacting

Redaction removes information for good: PumaPDF deletes the text, the image pixels and the drawings under each marked area from the file and draws a black bar in its place. A black box drawn over text in another program usually leaves the text in the file, where it can be copied out; PumaPDF's redaction does not.

1. Mark what to remove, in any mix of these ways:
   - Choose **Redact Area** (the gray box with an X) and drag a box over each area. Each mark is a dark gray box with an X; what is under it stays faintly visible so you can check the placement. Click a box to remove it.
   - Choose **Redact Text Lines** (the black bars) and drag along the text, as with **I-Beam**: each line you drag over gets a bar that covers just its text. Click a bar to remove it.
   - Select text with **Select**, then choose **Tools > Mark Selection for Redaction**.
   - Find text (for example a name or an account number) and click **Mark All for Redaction** in the find bar. Every match in the document is marked.
2. The red bar above the pages shows how many areas are marked. Nothing has been removed yet: placing, removing and clearing marks can be undone and redone with **Edit > Undo** and **Redo**, and the marks stay when you switch to another tool.
3. Save with **File > Save** or **Save As…**. PumaPDF warns that saving applies the redactions; click **Apply and Save** to go ahead, or **Cancel**. To keep the original file unchanged, use **Save As…** with a new name. After the save the redactions cannot be undone, and the undo history starts over.

Before the file is written, PumaPDF checks the result and fails, without saving, if any text you searched for can still be found, if any character remains inside a marked area, or if an area is not black. It also removes the document information, embedded files, scripts, and any bookmarks, comments or form values that repeat the redacted text, unless you tick **Keep the document information**. After a successful save the redacted document is shown.

Options:

- **Remove whole images that a mark touches** deletes such images instead of blacking out only the covered part.
- Rotated pages are supported; the marks follow the page as shown.

### Exporting as Markdown

Choose **File > Export as Markdown…**, choose the pages and options, click **Export…** and choose a name. PumaPDF writes a `.textbundle` folder with `text.md` and the images in `assets/`. Headings, paragraphs, lists, bold and italic text, tables and images are rebuilt; page numbers and repeated headers and footers are dropped.

With an AI service set up (see [AI Tools](#ai-tools)) two more options are available:

- **Clean up the text with AI** fixes broken lines, hyphenation, reading order, headings and lists, without changing the wording.
- **Read pages without text (scans) with AI** sends pages that have no text layer as images and uses the text the service reads.

### Printing

Choose **File > Print…** (**Cmd+P** or **Ctrl+P**). Pick the printer, the pages (`all` or a page range), the number of copies and two-sided printing, and whether to print in grayscale or scale pages to the paper. On Windows pages are printed as images at up to 600 DPI.

### Recognizing Text in Scans (OCR)

A scanned page is a picture: its text cannot be selected, copied or found. **Tools > Recognize Text (OCR)…** reads the text with your computer's own OCR engine and adds it to the page as an invisible layer, word by word over the picture of each word. The page looks exactly the same, but you can now select and copy its text, find it with **Find…**, export it as Markdown, and redact it with **Redact Text Lines**. This is what makes a PDF "searchable".

1. Select pages in the thumbnails if you want only some of them.
2. Choose **Tools > Recognize Text (OCR)…**.
3. Choose **Selected pages** or **Whole document**, and the **Language** of the text (English is chosen the first time; PumaPDF remembers your choice).
4. Click **Recognize**. A message confirms that the text is being recognized in the background; you can keep working, and the status bar shows the progress. When it is done, a second message tells you how many words were found on how many pages.

Pages that already have text, typed or recognized before, are skipped, so text is never doubled. The result is one step for **Undo** and is kept when you save. Nothing is sent over the network.

| Platform | OCR engine | Languages |
|----------|------------|-----------|
| macOS | Apple Vision | About 30 languages, built into macOS |
| Windows | Windows OCR | The languages with OCR support installed in **Settings > Time & language > Language & region**; add a language there to read it |
| Linux | Tesseract, if installed | Install `tesseract-ocr` and a package per language, for example `sudo apt install tesseract-ocr tesseract-ocr-fra` |

The optional AI tool **Read Selection as Text (AI)** instead shows the text of a region in a window, without adding it to the page.

### AI Tools

AI features are optional and off until you set up a service in **Settings**:

| Setting | What to enter |
|---------|---------------|
| **Service** | **OpenAI-compatible** for OpenAI, Ollama, LM Studio and similar services, **Anthropic**, or **Kiro CLI** (runs the `kiro-cli` program on this computer) |
| **Endpoint** | Leave empty for OpenAI. Choosing **Anthropic** fills in `https://api.anthropic.com/v1`. For Ollama on this computer use `http://localhost:11434/v1`. An address you typed is never replaced when you change the service. For **Kiro CLI** this row is the path to `kiro-cli`; leave it empty to find it automatically (`~/.local/bin`, then your `PATH`). |
| **API key** | Your key. Leave empty to use the `PUMAPDF_AI_KEY`, `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` environment variable, or for a local service that needs none. For **Kiro CLI**, leave it empty to use your Kiro CLI login, or enter a Kiro API key (passed to `kiro-cli` as `KIRO_API_KEY`, never on its command line). |
| **Model** | Leave empty for the default, or choose a model that can read images (for example `gpt-4o-mini`, or `llava` on Ollama). Once the endpoint and key are entered, the field becomes a menu of the models the service lists; **Refresh** asks again. If the service has no model list, type the model name. For **Kiro CLI**, leave it empty for Kiro's default; the menu lists the models `kiro-cli` offers. |

Settings asks the service for its model list only when a service is set up (an endpoint or a key), and only to fill that menu. An API key is never sent over plain `http` to another computer; use an `https` address.

**Kiro CLI** needs [Kiro CLI](https://kiro.dev/docs/cli/) installed and signed in (or an API key). PumaPDF runs it without a window and sends the prompt to it. For page images, PumaPDF saves them as temporary files in a private folder, lets Kiro read those files and no other tool, and deletes them afterwards. The text and images go to Kiro's service, so check it suits your documents.

Apart from that model list, nothing is sent until you choose an AI option, and then only the text or page images it needs. With a box selected (see [Selecting and Copying Text](#selecting-and-copying-text)), the **Tools** menu offers:

- **Selection as Markdown Table (AI)** turns a table into a Markdown table.
- **Selection as LaTeX Formula (AI)** turns a formula into LaTeX.
- **Read Selection as Text (AI)** reads text from a scanned or image-only region.

The result opens in a window with a **Copy** button. Check AI results before relying on them.

### Protected PDFs

When you open a PDF that needs a password, PumaPDF asks for it. While the document is open you can use every tool on it. **Save** writes it protected again with the same password (encrypted with AES-256). A separate owner password the file may have had is replaced by the open password. **Redact** and the export, split and extract commands write files without a password.

### Saving and Unsaved Changes

**Save** writes the whole document to a new file next to the original and then replaces it, so a failed save leaves the original file unchanged. If you close a window or quit (including **Cmd+Q** on macOS) with unsaved changes, PumaPDF asks whether to **Save**, **Don't Save** or **Cancel**, for each window with changes. With redaction marks, saving first asks to apply them (see [Redacting](#redacting)).

### Settings

Open **Settings…** from the **PumaPDF** menu on macOS or the **File** menu on Windows and Linux.

| Setting | Choices |
|---------|---------|
| **Theme** | Light or Dark. The change shows at once; **Cancel** undoes it. |
| **Font Size** | System, Small, Medium or Large, for the text of the window and dialogs |
| **Highlight** | The color of selections and active buttons, one for each theme. Leave it blank to use the system's selection color; the swatch opens a palette. |
| **AI service** | The optional AI service; see [AI Tools](#ai-tools) |

### AI Setup Check (command line)

AI features are optional and send content to a service you choose. To check that your service answers, set the environment variables and run `pumapdf ai-test`:

```
export PUMAPDF_AI_PROVIDER=openai        # openai, anthropic, ollama or kiro
export PUMAPDF_AI_BASE_URL=...           # optional; defaults per provider
export PUMAPDF_AI_MODEL=...              # optional; defaults per provider
export PUMAPDF_AI_KEY=...                # or OPENAI_API_KEY / ANTHROPIC_API_KEY / KIRO_API_KEY
pumapdf ai-test
```

`ollama` uses `http://localhost:11434/v1` and needs no key. `kiro` runs `kiro-cli` and uses its login when no key is set. The command prints the settings (never the key) and the model's reply.

### The Command-Line Tool

The `pumapdf` tool does the same page operations without the window:

```bash
pumapdf info report.pdf                       # page count and page sizes
pumapdf png report.pdf -p 1-3 -d 300          # PNG files next to the PDF
pumapdf png report.pdf -o ~/Desktop/pages     # every page, to a folder
pumapdf split report.pdf -e 1                 # one PDF per page
pumapdf split report.pdf -r "1-3;4-"          # one PDF per range
pumapdf extract report.pdf -p 5,1 -o out.pdf  # pages 5 and 1 into a new PDF
pumapdf remove report.pdf -p 2 -o out.pdf     # without -o, the input is replaced
pumapdf text report.pdf -p 1-3                # plain text in reading order
pumapdf markdown report.pdf                   # report.textbundle next to the PDF
```

Add `--password <password>` for an encrypted PDF. Run `pumapdf <command> --help` for every option.

### Merging, Reordering and Comparing from the Command Line

```bash
pumapdf merge a.pdf b.pdf scans/ "parts/*.pdf" -o all.pdf   # files, folders (their PDFs) and globs, in order
pumapdf reorder report.pdf --order "3,rest" -o out.pdf       # page 3 first; or --order reverse
pumapdf compare old.pdf new.pdf                              # text diff per page
pumapdf compare old.pdf new.pdf --visual --diff-dir diffs    # also pixel diff; PNGs of differing pages
pumapdf compare old.pdf new.pdf --json --report diff.json
```

Output files that exist are kept unless you add `--overwrite`. `compare` exits with 4 when the documents differ and 0 when they match. `--visual` renders both files (`--dpi`, default 72) and counts pixels whose color differs by more than `--threshold` (default 16 of 255); the diff pictures show changes in red over a faded copy of the first file. Text is compared line by line after collapsing white space.

### Batch Operations from the Command Line

`pumapdf batch <merge|split|reorder|ocr|compare>` applies one operation to many files. Inputs are files, folders (the PDFs directly in them) or globs such as `"scans/**/*.pdf"`.

```bash
pumapdf batch split inbox/ -o out -e 10 -t "{stem}_{n}.pdf" --jobs 4
pumapdf batch reorder "*.pdf" --order reverse -o reversed --dry-run
pumapdf batch ocr scans/ -o searchable --engine tesseract -j 0
pumapdf batch merge parts/ -o out -t "{op}-all.pdf"          # all inputs into one file
pumapdf batch merge books/ --per-folder                      # one <folder>-merged.pdf per folder
pumapdf batch compare new/ --against old/ -o reports --visual
```

| Option | Meaning |
|--------|---------|
| `-o`, `--out-dir` | Folder for the results (default: next to each input) |
| `-t`, `--template` | Output name: `{stem}`, `{name}`, `{n}` (part number) and `{op}`; defaults are `{stem}-part{n}.pdf`, `{stem}-reordered.pdf`, `{stem}-ocr.pdf`, `merged.pdf` and `{stem}-compare.txt` |
| `-j`, `--jobs` | Files processed at once; 0 means one per CPU (default 1) |
| `--dry-run` | List the files that would be written and stop |
| `--overwrite` | Replace existing outputs |

Before anything runs, the batch checks that no two jobs write the same file and that no output exists. Exit codes: 0 all done, 1 an error before any job ran (bad input, name clash, missing OCR engine), 2 bad command line, 3 one or more jobs failed (the others still finish), 4 `compare` found differences. PDFium takes one call at a time, so `--jobs` speeds up OCR (the engine runs outside) more than page edits.

### Redacting from the Command Line

`pumapdf redact` removes content for good: text, image pixels and vector shapes under the chosen areas are deleted from the page, and a black bar is drawn in their place. A redaction that only lays a black box over the text leaves the text in the file; this one does not.

```bash
pumapdf redact report.pdf -o clean.pdf --text "123-45-6789"
pumapdf redact report.pdf -o clean.pdf --text "Acme Corp" --text "Jane Roe"
pumapdf redact report.pdf -o clean.pdf --area 2:72,600,300,640
```

- `--text STR` redacts every occurrence of the text (any letter case) on every page. It can be given several times. If the text is not found, nothing is written.
- `--area PAGE:LEFT,BOTTOM,RIGHT,TOP` redacts a box. The page is numbered from 1; the numbers are points (1/72 inch) measured from the bottom left corner of the page. It can be given several times.
- Unless you add `--keep-metadata`, the document information, XMP metadata, page thumbnails, attached files, JavaScript, annotations under the areas, and the bookmarks and form field values that repeat redacted text are removed too.
- The file is always rewritten in full, with unused objects dropped, so the old content is not hiding in an earlier revision.

After redacting, the tool reopens the new file and checks it: none of the `--text` strings may appear in the page text, annotations, form values, metadata, bookmarks or the file's bytes; no visible character may sit inside an area; and each area must render black. If any check fails, the command exits with an error and writes no file.

| System | Where the tool is |
|--------|-------------------|
| macOS | `PumaPDF.app/Contents/Resources/bin/pumapdf`. To use it from any folder, link it onto your PATH, for example `ln -s /Applications/PumaPDF.app/Contents/Resources/bin/pumapdf /usr/local/bin/pumapdf`. |
| Windows | Next to `pumapdf-gui.exe`. The installer can add it to PATH. |
| Linux | `/usr/bin/pumapdf` (`.deb` and `.rpm`), or in the folder you unpacked the `.tar.gz` into |

### Extracting Text and Markdown (command line)

`pumapdf text` prints the text of the pages you choose (all by default) in reading order: top to bottom, left to right, with a two-column page read left column first. Pages are separated by a blank line.

`pumapdf markdown` rebuilds the pages as Markdown and writes a TextBundle folder:

```bash
pumapdf markdown report.pdf                      # report.textbundle next to the PDF
pumapdf markdown report.pdf -p 2-5 -o notes.textbundle
pumapdf markdown report.pdf --overwrite          # replace an existing bundle
pumapdf markdown report.pdf --stdout             # print it; images are left out
pumapdf markdown report.pdf --no-tables          # keep table text as plain paragraphs
```

The bundle holds `text.md`, `info.json` and an `assets/` folder. What the converter does:

- Text noticeably larger than the page's body text becomes a `#`, `##` or `###` heading.
- Bold and italic words are marked, unless nearly the whole page is bold or italic.
- Lines of one paragraph are joined, and a word hyphenated at the end of a line is rejoined.
- Bullets (`•`, `-`, `*`) and numbers (`1.`, `1)`) become list items.
- Tables become Markdown pipe tables at their place on the page, and their text is not repeated as paragraphs. Two kinds are found: tables drawn with lines (a full grid, or rules between the header and the body) and tables without lines, where three or more rows of short cells line up in the same two or more columns. The first row is the header. A cell that spans several columns keeps its text in the first of them, wrapped text in a cell is joined with spaces, and `|` is written as `\|`. Borderless detection is cautious: two-column body text, lists and tables whose cells hold whole sentences stay paragraphs. Use `--no-tables` to turn detection off.
- Page numbers and a header or footer that repeats on most pages are dropped.
- Each image on a page is saved as `assets/page3-img1.png` and linked where it sits among the text.

An existing bundle that has files in it is not touched unless you add `--overwrite`; that replaces `text.md`, `info.json` and `assets/` and leaves any other file in the folder. Scanned pages have no text to read, so they give no output until the OCR step of a later release.
### Recognizing Text from the Command Line

`pumapdf ocr` adds the invisible text layer to scanned pages, as **Recognize Text (OCR)** does:

```bash
pumapdf ocr --languages                              # the languages this computer reads
pumapdf ocr scan.pdf -o searchable.pdf               # every page without text, in English
pumapdf ocr scan.pdf -o searchable.pdf -p 2-5 -l fr-FR
```

| Option | Meaning |
|--------|---------|
| `-o`, `--output` | The PDF to write |
| `-p`, `--pages` | Pages to recognize (default: all); pages with text are skipped |
| `-l`, `--language` | A language code from `--languages` (default: English) |
| `--engine` | `system` (default: Apple Vision, Windows OCR, Tesseract on Linux) or `tesseract` (the `tesseract` command on any platform) |
| `--languages` | List the languages and stop |

If `tesseract` is not found (on the PATH, in `/opt/homebrew/bin`, `/usr/local/bin`, or at `PUMAPDF_TESSERACT`), the error says how to install it, for example `brew install tesseract` on macOS or `sudo apt install tesseract-ocr` on Linux.

### Forms, Text and Signature Images from the Command Line

These commands never change the input file; they write a new PDF with `-o`. Page numbers start at 1. Positions are in points (72 per inch), measured from the bottom left corner of the page.

```bash
pumapdf fields form.pdf                       # page, kind, name, value and options of every field
pumapdf fields form.pdf --json                # the same as JSON, for scripts
pumapdf fill form.pdf -o out.pdf name="Ada Lovelace" agree=yes country=France size=large
pumapdf fill form.pdf -o out.pdf --flatten name="Ada"   # also draw the values into the page and remove the fields
pumapdf add-text in.pdf -o out.pdf --page 1 --x 72 --y 700 --size 14 --color 0033aa --text "Line one\nLine two"
pumapdf add-image in.pdf -o out.pdf --page 1 --rect 72,100,222,160 signature.png
```

- **Fields.** `fill` takes `NAME=VALUE` pairs. A checkbox takes `yes`/`no`, `true`/`false`, `on`/`off` or `1`/`0`. A combo or list box takes the option text, and a radio group the export value shown in the `fields` list. A read-only field, a signature field, a push button or an option that does not exist is an error, and then nothing is written. The saved values show in other PDF viewers.
- **Not supported.** XFA forms (Adobe LiveCycle) and form JavaScript (calculations and validation) are ignored, and signature fields cannot be signed. Flattening also removes page links and other annotations.
- **Text.** `--font` is `helvetica`, `times` or `courier`, each with an optional `-bold`, `-italic` or `-bolditalic` suffix, or the path of a `.ttf` file, which is embedded in the PDF (needed for characters outside Western European text). `\n` in `--text` starts a new line, spaced by `--line-spacing` times the size (default 1.2).
- **Images.** `add-image` stretches the PNG to the `--rect left,bottom,right,top`, so pick a rectangle with the image's proportions. A transparent PNG, such as a signature, lets the page show through.

---

## File Locations

| File | Location | Purpose |
|------|----------|---------|
| Signatures | `~/.config/glowingcat/pumapdf-signatures/` (Windows: `.config\glowingcat\pumapdf-signatures` in your user folder) | Your saved signature images (PNG) |
| Settings | `~/.config/glowingcat/pumapdf-settings.json` (Windows: `.config\glowingcat\pumapdf-settings.json` in your user folder) | Theme, font size, the last folder used, the PNG resolution, the AI service settings (including the API key) and the saved license |
| PDFium library (macOS) | `PumaPDF.app/Contents/Frameworks/libpdfium.dylib` | The PDF engine |
| PDFium library (Windows) | `pdfium.dll` next to `pumapdf-gui.exe` | The PDF engine |
| PDFium library (Linux) | `/usr/lib/pumapdf/libpdfium.so`, or next to `pumapdf-gui` in the `.tar.gz` | The PDF engine |

Deleting the settings file resets all settings, including the saved license.

---

## Platform Support

| Platform | Status |
|----------|--------|
| macOS (Apple Silicon ARM64) | Full support |
| Windows (x64 and ARM64) | Full support |
| Linux (x64 and ARM64) | Full support |

PumaPDF is built with Rust, Slint and PDFium, the PDF engine used by Google Chrome. Intel Macs can run the ARM64 build under Rosetta 2.

### Platform-Specific Notes

**macOS:**
- The application menu bar is in the system menu bar.
- About, Settings and Quit are in the **PumaPDF** menu.

**Windows and Linux:**
- The menu bar is at the top of the window. About is in the **Help** menu, and Settings and Quit are in the **File** menu.

---

## Troubleshooting

| Problem | What to do |
|---------|-----------|
| "Password Required" | The PDF is protected. Type its password; the command-line tool takes `--password`. |
| "could not load the PDFium library" | The PDF engine is missing from the installation. Reinstall PumaPDF. If you built it yourself, run `scripts/fetch_pdfium.sh`, or set `PUMAPDF_PDFIUM_DIR` to the folder that holds the library. |
| Pages look blurry for a moment after zooming | PumaPDF shows the previous rendering stretched until the sharp one is ready. |
| Remove Pages says the PDF needs at least one page | You asked to remove every page. Leave at least one. |
| Save fails | Check that you can write to the folder, and that no other program has the file locked. Use **Save As…** to save somewhere else. |

### Feature Requests and Bug Reporting

You may report issues and request new features using our [GitHub issue tracker](https://github.com/richlesh/PumaPDF/issues).

---

## License Key

PumaPDF is free and open source software (GNU Affero General Public License v3.0). A license key is optional. It supports the continued development of the software, and entering one removes the registration reminders: the splash screen shown when the app starts and the reminder that appears every 10th time you open a document while the app is unlicensed.

### How to Obtain a License Key

1. Open the purchase page in your web browser. You can reach it from the **License Key** dialog (click the link **Donate at Glowing Cat Software to get a license key.**).
2. Complete the purchase using **the email address you want the key tied to**. The key is generated from that address, so use one you can still find later.
3. Keep the license key you receive and the email address you used. Together they are your license.

The key is **16 characters** (letters and digits), usually written in four groups of four: `XXXX-XXXX-XXXX-XXXX`.

### Entering Your License Key

1. Choose **Help > License Key…**.
2. Type or paste the **email address** you used for the purchase into the first field.
3. Type or paste the **16-character license key** into the second field. You can paste it with or without dashes, in upper or lower case. The dialog adds the dashes and capital letters for you.
4. When the email and key match, the **Save** button becomes active. Click **Save**. The registration reminder is gone from now on, and **About** shows that the app is licensed.

![License Key dialog](assets/LicenseKeyDialog.png)

Use **Cancel** to close the dialog without saving.

The email address is not case-sensitive and extra spaces before or after it are ignored. Your license key is checked on your own computer, so no internet connection is needed to enter it.

### Where Your License Is Stored

Your email address and license key are saved in the settings file (see [File Locations](#file-locations)). To move a license to another computer, enter the same email and key there. To remove a license from this computer, delete the license entries from the settings file while the app is closed (or delete the settings file, which also resets your other settings).

### Troubleshooting the License Dialog

| Problem | What to do |
|---------|-----------|
| **Save** stays gray | The email and key do not match. Check that the email is exactly the address used for the purchase, and that the key has 16 characters. |
| Pasted key looks different | That is normal: the dialog removes characters that are not letters or digits, makes letters uppercase, and adds a dash after every fourth character. |
| The reminder still appears after saving | Close and reopen the app, then open **About** to confirm it says the app is licensed. Re-enter the email and key if it does not. |
| The license is gone after reinstalling or on a new computer | Settings live in your home folder, not in the app. Enter the same email and key again. |
| You cannot find your key | Search your mailbox for the purchase receipt. If it is not there, contact Glowing Cat Software at [glowingcatsoftware.com](https://glowingcatsoftware.com) or through the [GitHub issue tracker](https://github.com/richlesh/PumaPDF/issues). |

### Why Support Open Source?

PumaPDF is released under the GNU Affero General Public License v3.0, which means it is free to use, study, modify, and share. Open source software like this is often maintained by small teams or individuals who rely on community support to keep improving it.

Purchasing a license key, even though the software is free, directly funds:

- **Ongoing development**: new features, platform support, and other enhancements
- **Bug fixes and maintenance**: keeping the app stable across macOS, Windows, and Linux
- **Long-term sustainability**: ensuring the project remains actively maintained

If PumaPDF is useful to you, considering a license purchase is a meaningful way to help sustain the open source ecosystem.

---

## License

PumaPDF is © 2026 Glowing Cat Software, released under the GNU Affero General Public License v3.0 or later. The source code is at [github.com/richlesh/PumaPDF](https://github.com/richlesh/PumaPDF). PumaPDF includes PDFium (BSD-3-Clause) and other third-party software; their licenses are in `THIRD_PARTY_NOTICES.md`, which ships with every installation.

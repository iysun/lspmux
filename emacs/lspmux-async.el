;;; lspmux-async.el --- Emacs 异步补全菜单 -*- lexical-binding: t; -*-

;; 跟协议放在同一仓库：通知格式变了就一起改。
;; 只发通知，沿用 eglot 已经拉起的进程。再起一份 lspmux 会把同一批上游开两遍。

(require 'cl-lib)

(declare-function eglot-current-server "eglot")
(declare-function eglot--TextDocumentIdentifier "eglot")
(declare-function eglot--pos-to-lsp-position "eglot")
(declare-function eglot-range-region "eglot")
(declare-function eglot-uri-to-path "eglot")
(declare-function eglot--lsp-position-to-point "eglot")
(declare-function jsonrpc-notify "jsonrpc")
(declare-function posframe-show "posframe")
(declare-function posframe-hide "posframe")
(declare-function yas-expand-snippet "yasnippet")
(declare-function iys-notify-show "iys-notify")
(defvar yas-minor-mode)

(defconst lspmux-async--menu-buffer " *lspmux-async*")
(defconst lspmux-async--rows 12)
;; 主题里 corfu 也是 tooltip / highlight / border。包可以不加载，外观沿用这几张脸。
(defgroup lspmux-async nil
  "异步补全菜单。"
  :group 'faces)
(defface lspmux-async-default '((t :inherit tooltip)) "菜单底。" :group 'lspmux-async)
(defface lspmux-async-current '((t :inherit highlight)) "当前候选。" :group 'lspmux-async)
(defface lspmux-async-annotation '((t :inherit completions-annotations)) "类型或详情。" :group 'lspmux-async)
(defface lspmux-async-border '((t :inherit border)) "边框。" :group 'lspmux-async)
(defface lspmux-async-deprecated '((t :inherit completions-group-separator)) "已弃用。" :group 'lspmux-async)
(defface lspmux-async-bar
  '((((background dark)) :background "#a8a8a8")
    (((background light)) :background "#505050")
    (t :background "gray"))
  "滚动条。"
  :group 'lspmux-async)
(defface lspmux-async-source-lsp
  '((t :inherit font-lock-function-name-face))
  "LSP 来源图标。"
  :group 'lspmux-async)
(defface lspmux-async-source-tags
  '((t :inherit font-lock-constant-face))
  "ctags 来源图标。"
  :group 'lspmux-async)
(declare-function nerd-icons-codicon "nerd-icons")
(declare-function nerd-icons-octicon "nerd-icons")
(defconst lspmux-async--kind-names
  [nil "Text" "Method" "Function" "Constructor" "Field" "Variable"
       "Class" "Interface" "Module" "Property" "Unit" "Value" "Enum"
       "Keyword" "Snippet" "Color" "File" "Reference" "Folder"
       "EnumMember" "Constant" "Struct" "Event" "Operator" "TypeParameter"])
(defvar lspmux-async-menu-mode)
(defvar lspmux-async-mode)
(defvar iys-notify-persist-commands)
(declare-function evil-define-key* "evil")
(declare-function evil-define-minor-mode-key "evil")
(declare-function xref-push-marker-stack "xref")
(declare-function yas-minor-mode "yasnippet")
(defvar lspmux-async--pending (make-hash-table :test 'equal))

(defvar-local lspmux-async--complete-tick 0)
(defvar-local lspmux-async--hover-tick 0)
(defvar-local lspmux-async--definition-tick 0)
(defvar-local lspmux-async--resolve-tick 0)
(defvar lspmux-async-auto nil
  "非 nil 时，打字停一下就弹出菜单。nil 时只有 \\[lspmux-async-complete] 才弹。")
(defvar lspmux-async-local-capfs nil
  "本地候选。capf 列表，或一个返回该列表的函数。")
(defvar-local lspmux-async--items nil)
(defvar-local lspmux-async--local nil)
(defvar-local lspmux-async--shown nil)
(defvar-local lspmux-async--index 0)
(defvar-local lspmux-async--start nil)
(defvar-local lspmux-async--timer nil)
(defvar-local lspmux-async--resolve-timer nil)
(defvar-local lspmux-async--resolve-index nil)
;; hide 时记下的补全 tick。同一 tick 的迟到推送不再把菜单打开。
(defvar-local lspmux-async--closed-tick 0)

(defun lspmux-async--server ()
  (and (fboundp 'eglot-current-server) (eglot-current-server)))

(defun lspmux-async--notify (method params)
  (when-let* ((server (lspmux-async--server)))
    (jsonrpc-notify server method params)))

(defun lspmux-async--remember (kind tick)
  (when-let* ((server (lspmux-async--server)))
    ;; 同一 tick 可能推两次（300ms 先到，慢上游随后补上）。只丢掉被新 tick 取代的那次。
    (when (> tick 1)
      (remhash (list server kind (1- tick)) lspmux-async--pending))
    (puthash (list server kind tick) (current-buffer) lspmux-async--pending)))

(defun lspmux-async--buffer (server kind tick)
  (let ((buf (gethash (list server kind tick) lspmux-async--pending)))
    (and (buffer-live-p buf) buf)))

(defun lspmux-async--uri ()
  ;; 与 eglot 发给同一条连接的 didChange 用同一套 URI / UTF-16。
  (plist-get (eglot--TextDocumentIdentifier) :uri))

(defun lspmux-async--prefix ()
  (let ((bounds (bounds-of-thing-at-point 'symbol)))
    (if (and bounds (<= (car bounds) (point)))
        (buffer-substring-no-properties (car bounds) (min (point) (cdr bounds)))
      "")))

(defun lspmux-async--prefix-start ()
  (let ((bounds (bounds-of-thing-at-point 'symbol)))
    (if (and bounds (<= (car bounds) (point)))
        (car bounds)
      (point))))

(defun lspmux-async--trigger-p ()
  (and (> (point) (point-min))
       (memq (char-before) '(?. ?: ?# ?<))))

(defun lspmux-async--list (value)
  (cond ((vectorp value) (append value nil))
        ((consp value) value)
        (t nil)))

(defun lspmux-async--true-p (value)
  (and value (not (eq value :json-false))))

(defun lspmux-async--text (item)
  (or (plist-get item :filterText) (plist-get item :label) ""))

(defun lspmux-async--match (item prefix)
  "用当前 `completion-styles' 过滤。orderless 开着时和以前 corfu 同一套规则。"
  (or (string-empty-p prefix)
      (let* ((text (lspmux-async--text item))
             (completion-ignore-case t)
             (hit (condition-case nil
                      (completion-all-completions
                       prefix (list text) nil (length prefix))
                    (error (string-prefix-p prefix text t)))))
        (if (eq hit t) t hit))))

(defun lspmux-async--markup (contents)
  (cond
   ((or (null contents) (eq contents :json-false)) nil)
   ((stringp contents) contents)
   ((vectorp contents)
    (string-join (delq nil (mapcar #'lspmux-async--markup contents)) "\n\n"))
   ((listp contents) (plist-get contents :value))))

(defun lspmux-async--posframe-p ()
  (and (display-graphic-p) (require 'posframe nil t)))

(defun lspmux-async--dismiss ()
  "关掉菜单。不取消在飞的补全，同一 tick 的下一次推送还能再打开。"
  (when (fboundp 'posframe-hide)
    (posframe-hide lspmux-async--menu-buffer))
  (when lspmux-async-menu-mode
    (lspmux-async-menu-mode -1)))

(defun lspmux-async-hide ()
  "关掉补全菜单，并取消还在飞的这次补全。"
  (interactive)
  (when (and (lspmux-async--server) (> lspmux-async--complete-tick 0))
    (setq lspmux-async--closed-tick lspmux-async--complete-tick)
    (lspmux-async--notify :lspmux/cancel (list :tick lspmux-async--complete-tick)))
  (when (timerp lspmux-async--timer)
    (cancel-timer lspmux-async--timer)
    (setq lspmux-async--timer nil))
  (when (timerp lspmux-async--resolve-timer)
    (cancel-timer lspmux-async--resolve-timer)
    (setq lspmux-async--resolve-timer nil))
  (lspmux-async--dismiss))

(defun lspmux-async--color (face attr)
  (let ((v (face-attribute face attr nil t)))
    (if (or (null v) (eq v 'unspecified)) nil v)))

(defconst lspmux-async--label-max 32)
(defconst lspmux-async--note-max 24)

(defun lspmux-async--one-line (text)
  (replace-regexp-in-string "[\n\r\t]+" " " (or text "")))

(defun lspmux-async--display-label (label)
  "jdtls 把包名接在 ` - ' 后面，菜单里只留符号名。"
  (setq label (lspmux-async--one-line label))
  (if (string-match "\\`\\(.*?\\) - [A-Za-z0-9_$]+\\(?:\\.[A-Za-z0-9_$]+\\)+\\'" label)
      (match-string 1 label)
    label))

(defun lspmux-async--short-detail (text)
  "全限定名只留最后两段。其它过长文本从末尾截掉。"
  (setq text (lspmux-async--one-line text))
  (cond
   ((and (string-match "\\`[A-Za-z0-9_$.]+\\'" text)
         (>= (cl-count ?. text) 2))
    (mapconcat #'identity (last (split-string text "\\." t) 2) "."))
   ((<= (string-width text) lspmux-async--note-max) text)
   (t (concat (truncate-string-to-width text (1- lspmux-async--note-max)) "…"))))

(defun lspmux-async--note (item)
  "右侧注释：详情优先，否则用补全种类。"
  (let* ((details (plist-get item :labelDetails))
         (detail (or (plist-get item :detail)
                     (and (listp details)
                          (or (plist-get details :detail)
                              (plist-get details :description)))))
         (kind (plist-get item :kind))
         (name (and (integerp kind)
                    (< kind (length lspmux-async--kind-names))
                    (aref lspmux-async--kind-names kind))))
    (lspmux-async--short-detail
     (cond ((and (stringp detail) (not (string-empty-p detail))) detail)
           ((stringp name) name)
           (t "")))))

(defun lspmux-async--pad (text width)
  (let ((shown (truncate-string-to-width text width 0 ?\s)))
    (concat shown (make-string (max 0 (- width (string-width shown))) ?\s))))

(defun lspmux-async--glyph (which face fallback)
  "WHICH 的 nerd 图标。没有 nerd-icons 时用 FALLBACK。"
  (or (and (require 'nerd-icons nil t)
           (condition-case nil
               (pcase which
                 ('lsp (nerd-icons-codicon "nf-cod-server" :face face))
                 ('ctags (nerd-icons-octicon "nf-oct-tag" :face face)))
             (error nil)))
      (propertize fallback 'face face)))

(defun lspmux-async--source-mark (item)
  "名字前的来源图标。本地词留白，避免被画成 LSP。"
  (let ((icon (cond
               ((plist-get item :lspmux-async-local) " ")
               ((equal (plist-get item :lspmuxSource) "ctags")
                (lspmux-async--glyph 'ctags 'lspmux-async-source-tags "○"))
               (t (lspmux-async--glyph 'lsp 'lspmux-async-source-lsp "●")))))
    (concat icon (make-string (max 0 (- 2 (string-width icon))) ?\s))))

(defun lspmux-async--line (item prefix current label-w note-w thumb)
  (let* ((label (lspmux-async--display-label (or (plist-get item :label) "")))
         (hit (let ((n (min (length prefix) (length label)))
                    (i 0))
                (while (and (< i n)
                            (eq (downcase (aref prefix i))
                                (downcase (aref label i))))
                  (setq i (1+ i)))
                i))
         (body (concat (propertize (substring label 0 hit)
                                   'face 'completions-common-part)
                       (substring label hit)))
         (line (concat (lspmux-async--source-mark item)
                       (lspmux-async--pad body label-w)
                       (if (> note-w 0)
                           (concat "  "
                                   (propertize (lspmux-async--pad (lspmux-async--note item) note-w)
                                               'face 'lspmux-async-annotation))
                         "")
                       (propertize " " 'face (if thumb 'lspmux-async-bar 'lspmux-async-default)))))
    (when (lspmux-async--deprecated-p item)
      (add-face-text-property 0 (length line) 'lspmux-async-deprecated 'append line))
    (when current
      (add-face-text-property 0 (length line) 'lspmux-async-current 'append line))
    line))

(defun lspmux-async--deprecated-p (item)
  (or (lspmux-async--true-p (plist-get item :deprecated))
      (seq-some (lambda (tag) (eq tag 1))
                (lspmux-async--list (plist-get item :tags)))))

(defun lspmux-async--popup ()
  (lspmux-async-menu-mode 1)
  (when (lspmux-async--posframe-p)
    (let* ((items lspmux-async--shown)
           (index lspmux-async--index)
           (start (max 0 (min index (max 0 (- (length items) lspmux-async--rows)))))
           (window (seq-subseq items start (min (length items) (+ start lspmux-async--rows))))
           (n (length items))
           (vis (length window))
           (thumb-h (max 1 (round (* vis (/ (float vis) (max n 1))))))
           (thumb-at (if (<= n vis) 0
                       (round (* (- vis thumb-h)
                                 (/ (float start) (max 1 (- n vis)))))))
           (prefix (lspmux-async--prefix))
           (label-w (min lspmux-async--label-max
                          (apply #'max 1 (mapcar (lambda (it)
                                                   (string-width
                                                    (lspmux-async--display-label
                                                     (or (plist-get it :label) ""))))
                                                 window))))
           (note-w (min lspmux-async--note-max
                        (apply #'max 0 (mapcar (lambda (it)
                                                 (string-width (lspmux-async--note it)))
                                               window))))
           (row 0)
           (bg (lspmux-async--color 'lspmux-async-default :background))
           (fg (lspmux-async--color 'lspmux-async-default :foreground))
           (border (or (lspmux-async--color 'lspmux-async-border :background)
                       (lspmux-async--color 'border :background))))
      (with-current-buffer (get-buffer-create lspmux-async--menu-buffer)
        (erase-buffer)
        (setq truncate-lines t
              word-wrap nil)
        (dolist (item window)
          (insert (lspmux-async--line item prefix (= (+ start row) index)
                                      label-w note-w
                                      (<= thumb-at row (+ thumb-at thumb-h -1)))
                  "\n")
          (setq row (1+ row))))
      (apply #'posframe-show
             (append
              (list lspmux-async--menu-buffer
                    :position (point)
                    :internal-border-width 1
                    :accept-focus nil
                    :max-height (1+ lspmux-async--rows)
                    :override-parameters '((cursor-type . nil)
                                           (no-accept-focus . t)))
              (and (stringp bg) (list :background-color bg))
              (and (stringp fg) (list :foreground-color fg))
              (and (stringp border) (list :internal-border-color border)))))))

(defun lspmux-async--local-capfs ()
  (if (functionp lspmux-async-local-capfs)
      (funcall lspmux-async-local-capfs)
    lspmux-async-local-capfs))

(defun lspmux-async--local-items ()
  "从本地 capf 取候选。这些调用不发 LSP 请求。"
  (let (items)
    (dolist (fn (lspmux-async--local-capfs))
      (when (functionp fn)
        (when-let* ((res (funcall fn)))
          (when (and (listp res) (numberp (nth 0 res)) (numberp (nth 1 res)))
            (let* ((beg (nth 0 res))
                   (table (nth 2 res))
                   (annotate (plist-get (nthcdr 3 res) :annotation-function))
                   (prefix (buffer-substring-no-properties
                            beg (min (point) (nth 1 res))))
                   (cands (condition-case nil
                              (all-completions prefix table)
                            (error nil))))
              (dolist (cand (seq-take cands 80))
                (when (stringp cand)
                  (push (list :label cand
                              :insertText cand
                              :detail (and (functionp annotate)
                                           (condition-case nil
                                               (funcall annotate cand)
                                             (error nil)))
                              :lspmux-async-local t
                              :beg beg)
                        items))))))))
    (nreverse items)))

(defun lspmux-async--refresh-local ()
  (setq lspmux-async--local (lspmux-async--local-items)))

(defun lspmux-async--candidates ()
  "LSP 在前。同名时留下 LSP 那条，本地词只补缺。"
  (let ((seen (make-hash-table :test 'equal))
        out)
    (dolist (item (append lspmux-async--items lspmux-async--local))
      (let ((label (or (plist-get item :label) "")))
        (unless (or (string-empty-p label) (gethash label seen))
          (puthash label t seen)
          (push item out))))
    (nreverse out)))

(defun lspmux-async--narrow (prefix)
  (let* ((selected (nth lspmux-async--index lspmux-async--shown))
         (shown (seq-filter (lambda (item) (lspmux-async--match item prefix))
                            (lspmux-async--candidates)))
         (index (or (seq-position shown selected #'eq) 0))
         (same (and lspmux-async-menu-mode
                    (equal shown lspmux-async--shown)
                    (= index lspmux-async--index))))
    (setq lspmux-async--shown shown
          lspmux-async--index index
          lspmux-async--start (lspmux-async--prefix-start))
    ;; 候选没变就别再改子 frame。PGTK 上每次改尺寸都要等合成器。
    (unless same
      (if shown
          (lspmux-async--popup)
        (lspmux-async--dismiss)))))

(defun lspmux-async--request (&optional force)
  (let ((prefix (lspmux-async--prefix)))
    (if (not (or force (>= (length prefix) 1) (lspmux-async--trigger-p)))
        (when lspmux-async-menu-mode
          (lspmux-async-hide))
      (lspmux-async--refresh-local)
      (lspmux-async--narrow prefix)
      (when (lspmux-async--server)
        (setq lspmux-async--complete-tick (1+ lspmux-async--complete-tick))
        (lspmux-async--remember 'complete lspmux-async--complete-tick)
        (lspmux-async--notify
         :lspmux/complete
         (list :uri (lspmux-async--uri)
               :position (eglot--pos-to-lsp-position)
               :tick lspmux-async--complete-tick
               :prefix prefix))))))

(defun lspmux-async--schedule ()
  (when (timerp lspmux-async--timer)
    (cancel-timer lspmux-async--timer))
  (let ((buf (current-buffer)))
    (setq lspmux-async--timer
          (run-with-idle-timer
           0.05 nil
           (lambda ()
             (when (buffer-live-p buf)
               (with-current-buffer buf
                 (when lspmux-async-mode
                   (lspmux-async--request)))))))))

(defun lspmux-async--post-command ()
  (cond
   ((memq this-command '(lspmux-async-next lspmux-async-prev
                         lspmux-async-next-page lspmux-async-prev-page
                         lspmux-async-accept lspmux-async-complete))
    nil)
   ((memq this-command '(self-insert-command
                         org-self-insert-command
                         evil-delete-backward-char
                         evil-delete-backward-char-and-join))
    ;; 菜单已经开着时先收窄，打字不必等 lspmux。没开着则只在 auto 时才去要。
    (when lspmux-async-menu-mode
      (lspmux-async--refresh-local)
      (lspmux-async--narrow (lspmux-async--prefix)))
    (when (or lspmux-async-auto lspmux-async-menu-mode)
      (lspmux-async--schedule)))
   (lspmux-async-menu-mode
    (lspmux-async-hide))))

(defun lspmux-async--apply-items (items)
  (unless (eq lspmux-async--closed-tick lspmux-async--complete-tick)
    (setq lspmux-async--items (lspmux-async--list items))
    (lspmux-async--narrow (lspmux-async--prefix))))

(defun lspmux-async--insert (item start)
  (if (plist-get item :lspmux-async-local)
      (let ((beg (or (plist-get item :beg) start)))
        (when (and beg (<= beg (point)))
          (delete-region beg (point)))
        (insert (or (plist-get item :insertText) (plist-get item :label) "")))
    (lspmux-async--insert-lsp item start)))

(defun lspmux-async--edit-range (edit)
  (and (listp edit)
       (or (plist-get edit :range)
           (plist-get edit :replace)
           (plist-get edit :insert))))

(defun lspmux-async--covers-prefix-p (text prefix)
  "TEXT 已经含当前前缀时，应按整词替换，不能再插一遍。"
  (and (stringp text) (stringp prefix) (not (string-empty-p prefix))
       (string-prefix-p prefix text t)))

(defun lspmux-async--insert-lsp (item start)
  (let* ((fmt (plist-get item :insertTextFormat))
         (edit (plist-get item :textEdit))
         (text (or (and (listp edit) (plist-get edit :newText))
                   (plist-get item :insertText)
                   (plist-get item :label)
                   ""))
         (prefix (and start (<= start (point))
                      (buffer-substring-no-properties start (point))))
         (range (lspmux-async--edit-range edit)))
    ;; 零宽 textEdit 可能在词首，也可能在光标处；newText 仍是整词。
    ;; 范围是请求发出时的位置，接受前又打了几个字母就会对不上。
    (cond
     ((lspmux-async--covers-prefix-p text prefix)
      (delete-region start (point)))
     (range
      (pcase-let ((`(,beg . ,end) (eglot-range-region range)))
        (when (< end (point))
          (setq end (point)))
        (delete-region beg end)
        (goto-char beg)))
     ((and start (<= start (point)))
      (delete-region start (point))))
    (if (and (eql fmt 2) (require 'yasnippet nil t))
        (progn
          (unless yas-minor-mode (yas-minor-mode 1))
          (yas-expand-snippet text))
      (insert text))))

(defun lspmux-async-next ()
  "选中下一条补全。"
  (interactive)
  (when lspmux-async--shown
    (setq lspmux-async--index (mod (1+ lspmux-async--index) (length lspmux-async--shown)))
    (lspmux-async--popup)
    (lspmux-async--schedule-resolve)))

(defun lspmux-async-prev ()
  "选中上一条补全。"
  (interactive)
  (when lspmux-async--shown
    (setq lspmux-async--index
          (mod (1- lspmux-async--index) (length lspmux-async--shown)))
    (lspmux-async--popup)
    (lspmux-async--schedule-resolve)))

(defun lspmux-async--page (delta)
  (when lspmux-async--shown
    (setq lspmux-async--index
          (max 0 (min (1- (length lspmux-async--shown))
                      (+ lspmux-async--index delta))))
    (lspmux-async--popup)
    (lspmux-async--schedule-resolve)))

(defun lspmux-async-next-page ()
  "向下翻一页候选。"
  (interactive)
  (lspmux-async--page lspmux-async--rows))

(defun lspmux-async-prev-page ()
  "向上翻一页候选。"
  (interactive)
  (lspmux-async--page (- lspmux-async--rows)))

(defun lspmux-async-accept ()
  "插入当前补全。snippet 交给 yasnippet。"
  (interactive)
  (let ((item (nth lspmux-async--index lspmux-async--shown))
        (start lspmux-async--start))
    (lspmux-async-hide)
    (when item
      (lspmux-async--insert item start))))

(defun lspmux-async-complete ()
  "弹出补全菜单。有语言服务器就发通知，本地词马上显示。"
  (interactive)
  (lspmux-async--request t))

(defun lspmux-async--schedule-resolve ()
  (when (timerp lspmux-async--resolve-timer)
    (cancel-timer lspmux-async--resolve-timer))
  (let ((buf (current-buffer))
        (index lspmux-async--index))
    (setq lspmux-async--resolve-timer
          (run-with-idle-timer
           0.4 nil
           (lambda ()
             (when (buffer-live-p buf)
               (with-current-buffer buf
                 (lspmux-async--resolve index))))))))

(defun lspmux-async--resolve (index)
  (let ((item (nth index lspmux-async--shown)))
    (when (and item (plist-get item :data) (lspmux-async--server))
      (setq lspmux-async--resolve-tick (1+ lspmux-async--resolve-tick)
            lspmux-async--resolve-index index)
      (lspmux-async--remember 'resolve lspmux-async--resolve-tick)
      (lspmux-async--notify :lspmux/resolve
                             (list :tick lspmux-async--resolve-tick :item item)))))

(defun lspmux-async--apply-resolve (item)
  (when (and item (eq lspmux-async--resolve-index lspmux-async--index))
    (setf (nth lspmux-async--index lspmux-async--shown) item)
    (when-let* ((doc (lspmux-async--markup (plist-get item :documentation))))
      (when (and (not (string-empty-p doc)) (fboundp 'iys-notify-show))
        (iys-notify-show doc)))))

(defun lspmux-async-hover ()
  "看光标处的 LSP 文档。等 `lspmux/hoverResult' 再弹。"
  (interactive)
  (unless (lspmux-async--server)
    (user-error "没有 LSP"))
  (setq lspmux-async--hover-tick (1+ lspmux-async--hover-tick))
  (lspmux-async--remember 'hover lspmux-async--hover-tick)
  (lspmux-async--notify :lspmux/hover
                         (list :uri (lspmux-async--uri)
                               :position (eglot--pos-to-lsp-position)
                               :tick lspmux-async--hover-tick)))

(defun lspmux-async--apply-hover (contents)
  (if-let* ((text (lspmux-async--markup contents)))
      (if (fboundp 'iys-notify-show)
          (iys-notify-show text)
        (message "%s" text))
    (message "没有文档")))

(defun lspmux-async--goto (loc)
  (let* ((uri (or (plist-get loc :uri) (plist-get loc :targetUri)))
         (range (or (plist-get loc :range)
                    (plist-get loc :targetSelectionRange)
                    (plist-get loc :targetRange)))
         (start (plist-get range :start)))
    (unless (and uri start)
      (user-error "没有定义"))
    (xref-push-marker-stack)
    (find-file (eglot-uri-to-path uri))
    (goto-char (eglot--lsp-position-to-point start))))

(defun lspmux-async--apply-definition (locations)
  (let ((locs (lspmux-async--list locations)))
    (cond
     ((null locs) (message "没有定义"))
     ((null (cdr locs)) (lspmux-async--goto (car locs)))
     (t
      (let* ((labels (mapcar (lambda (loc)
                               (or (plist-get loc :uri) (plist-get loc :targetUri) ""))
                             locs))
             (choice (completing-read "定义: " labels nil t))
             (idx (cl-position choice labels :test #'equal)))
        (when idx
          (lspmux-async--goto (nth idx locs))))))))

(defun lspmux-async-definition ()
  "跳到定义。位置等 `lspmux/definitionResult'，不调用会阻塞的 xref。"
  (interactive)
  (unless (lspmux-async--server)
    (user-error "没有 LSP"))
  (setq lspmux-async--definition-tick (1+ lspmux-async--definition-tick))
  (lspmux-async--remember 'definition lspmux-async--definition-tick)
  (lspmux-async--notify :lspmux/definition
                         (list :uri (lspmux-async--uri)
                               :position (eglot--pos-to-lsp-position)
                               :tick lspmux-async--definition-tick)))

(define-minor-mode lspmux-async-menu-mode
  "补全菜单开着时接管翻页和接受。"
  :lighter ""
  :keymap (let ((map (make-sparse-keymap)))
            (define-key map (kbd "C-n") #'lspmux-async-next)
            (define-key map (kbd "C-p") #'lspmux-async-prev)
            (define-key map (kbd "<down>") #'lspmux-async-next)
            (define-key map (kbd "<up>") #'lspmux-async-prev)
            (define-key map (kbd "C-v") #'lspmux-async-next-page)
            (define-key map (kbd "M-v") #'lspmux-async-prev-page)
            (define-key map (kbd "<next>") #'lspmux-async-next-page)
            (define-key map (kbd "<prior>") #'lspmux-async-prev-page)
            (define-key map (kbd "RET") #'lspmux-async-accept)
            (define-key map (kbd "TAB") #'lspmux-async-accept)
            (define-key map (kbd "C-g") #'lspmux-async-hide)
            map)
  (when (and lspmux-async-menu-mode (fboundp 'evil-normalize-keymaps))
    (evil-normalize-keymaps)))

(define-minor-mode lspmux-async-mode
  "补全菜单。有 eglot 时 LSP 候选走通知；本地词来自 `lspmux-async-local-capfs'。
诊断仍走 eglot 收到的 publishDiagnostics，由 flymake 在空闲时画。"
  :lighter ""
  :keymap (let ((map (make-sparse-keymap)))
            (define-key map (kbd "C-M-i") #'lspmux-async-complete)
            map)
  (if lspmux-async-mode
      (add-hook 'post-command-hook #'lspmux-async--post-command nil t)
    (remove-hook 'post-command-hook #'lspmux-async--post-command t)
    (lspmux-async-hide)))

;; 用函数，不用宏：启动时 evil 还没加载，宏展开会失败。
(with-eval-after-load 'evil
  (evil-define-key* 'insert lspmux-async-menu-mode-map
    (kbd "C-n") #'lspmux-async-next
    (kbd "C-p") #'lspmux-async-prev
    (kbd "RET") #'lspmux-async-accept
    (kbd "TAB") #'lspmux-async-accept
    (kbd "C-v") #'lspmux-async-next-page
    (kbd "M-v") #'lspmux-async-prev-page
    (kbd "C-g") #'lspmux-async-hide)
  (evil-define-minor-mode-key 'normal 'lspmux-async-mode
    (kbd "gd") #'lspmux-async-definition
    (kbd "M-.") #'lspmux-async-definition
    (kbd "gh") #'lspmux-async-hover)
  (evil-define-minor-mode-key 'insert 'lspmux-async-mode
    (kbd "C-M-i") #'lspmux-async-complete))

;; 文档走 iys-notify 时，翻候选不要把通知关掉。没有这个包则只 message。
(with-eval-after-load 'iys-notify
  (dolist (cmd '(lspmux-async-next lspmux-async-prev
                 lspmux-async-next-page lspmux-async-prev-page
                 lspmux-async-hover))
    (add-to-list 'iys-notify-persist-commands cmd)))

(defun lspmux-async--deliver (server kind tick fn)
  (when-let* ((buf (lspmux-async--buffer server kind tick)))
    (with-current-buffer buf
      (funcall fn))))

(with-eval-after-load 'eglot
  (cl-defmethod eglot-handle-notification
    (server (_method (eql lspmux/completion)) &key tick items &allow-other-keys)
    (lspmux-async--deliver
     server 'complete tick
     (lambda ()
       (when (eq tick lspmux-async--complete-tick)
         (lspmux-async--apply-items items)))))

  (cl-defmethod eglot-handle-notification
    (server (_method (eql lspmux/hoverResult)) &key tick contents &allow-other-keys)
    (lspmux-async--deliver
     server 'hover tick
     (lambda ()
       (when (eq tick lspmux-async--hover-tick)
         (lspmux-async--apply-hover contents)))))

  (cl-defmethod eglot-handle-notification
    (server (_method (eql lspmux/definitionResult)) &key tick locations &allow-other-keys)
    (lspmux-async--deliver
     server 'definition tick
     (lambda ()
       (when (eq tick lspmux-async--definition-tick)
         (lspmux-async--apply-definition locations)))))

  (cl-defmethod eglot-handle-notification
    (server (_method (eql lspmux/resolveResult)) &key tick item &allow-other-keys)
    (lspmux-async--deliver
     server 'resolve tick
     (lambda ()
       (when (eq tick lspmux-async--resolve-tick)
         (lspmux-async--apply-resolve item))))))

(provide 'lspmux-async)
;;; lspmux-async.el ends here

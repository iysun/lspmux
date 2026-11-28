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
(defvar lspmux-async-menu-mode)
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
(defvar-local lspmux-async--items nil)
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

(defun lspmux-async--match (item prefix)
  (or (string-empty-p prefix)
      (string-prefix-p prefix
                       (or (plist-get item :filterText) (plist-get item :label) "")
                       t)))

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

(defun lspmux-async--popup ()
  (lspmux-async-menu-mode 1)
  (when (lspmux-async--posframe-p)
    (let* ((items lspmux-async--shown)
           (index lspmux-async--index)
           (start (max 0 (min index (max 0 (- (length items) 12)))))
           (window (seq-subseq items start (min (length items) (+ start 12))))
           (i start))
      (with-current-buffer (get-buffer-create lspmux-async--menu-buffer)
        (erase-buffer)
        (dolist (item window)
          (insert (propertize (or (plist-get item :label) "")
                              'face (if (= i index) 'highlight 'default))
                  "\n")
          (setq i (1+ i)))
        (when (< i (length items))
          (insert (propertize (format "+%d" (- (length items) i)) 'face 'shadow))))
      (posframe-show lspmux-async--menu-buffer
                     :position (point)
                     :internal-border-width 1
                     :accept-focus nil
                     :max-height 14
                     :override-parameters '((cursor-type . nil)
                                            (no-accept-focus . t))))))

(defun lspmux-async--narrow (prefix)
  (let* ((selected (nth lspmux-async--index lspmux-async--shown))
         (shown (seq-filter (lambda (item) (lspmux-async--match item prefix))
                            lspmux-async--items))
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
      (when lspmux-async--items
        (lspmux-async--narrow prefix))
      (setq lspmux-async--complete-tick (1+ lspmux-async--complete-tick))
      (lspmux-async--remember 'complete lspmux-async--complete-tick)
      (lspmux-async--notify
       :lspmux/complete
       (list :uri (lspmux-async--uri)
             :position (eglot--pos-to-lsp-position)
             :tick lspmux-async--complete-tick
             :prefix prefix)))))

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
                 (when (lspmux-async--server)
                   (lspmux-async--request)))))))))

(defun lspmux-async--post-command ()
  (cond
   ((memq this-command '(lspmux-async-next lspmux-async-prev lspmux-async-accept))
    nil)
   ((memq this-command '(self-insert-command
                         org-self-insert-command
                         evil-delete-backward-char
                         evil-delete-backward-char-and-join
                         lspmux-async-complete))
    ;; 新响应回来前先收窄手里的列表，打字不必等 lspmux。
    (when (and lspmux-async-menu-mode lspmux-async--items)
      (lspmux-async--narrow (lspmux-async--prefix)))
    (lspmux-async--schedule))
   (lspmux-async-menu-mode
    (lspmux-async-hide))))

(defun lspmux-async--apply-items (items)
  (unless (eq lspmux-async--closed-tick lspmux-async--complete-tick)
    (setq lspmux-async--items (lspmux-async--list items))
    (lspmux-async--narrow (lspmux-async--prefix))))

(defun lspmux-async--insert (item start)
  (let* ((fmt (plist-get item :insertTextFormat))
         (edit (plist-get item :textEdit))
         (text (or (and (listp edit) (plist-get edit :newText))
                   (plist-get item :insertText)
                   (plist-get item :label)
                   "")))
    (if (and (listp edit) (plist-get edit :range))
        (pcase-let ((`(,beg . ,end) (eglot-range-region (plist-get edit :range))))
          (delete-region beg end)
          (goto-char beg))
      (when (and start (<= start (point)))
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

(defun lspmux-async-accept ()
  "插入当前补全。snippet 交给 yasnippet。"
  (interactive)
  (let ((item (nth lspmux-async--index lspmux-async--shown))
        (start lspmux-async--start))
    (lspmux-async-hide)
    (when item
      (lspmux-async--insert item start))))

(defun lspmux-async-complete ()
  "向 lspmux 要一次补全，结果回来再弹菜单。"
  (interactive)
  (unless (lspmux-async--server)
    (user-error "没有 LSP"))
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
            (define-key map (kbd "RET") #'lspmux-async-accept)
            (define-key map (kbd "TAB") #'lspmux-async-accept)
            (define-key map (kbd "C-g") #'lspmux-async-hide)
            map)
  (when (and lspmux-async-menu-mode (fboundp 'evil-normalize-keymaps))
    (evil-normalize-keymaps)))

(define-minor-mode lspmux-async-mode
  "在 eglot 管的 buffer 里用 lspmux 通知做补全、悬停和跳转。
诊断仍走 eglot 收到的 publishDiagnostics，由 flymake 在空闲时画。"
  :lighter " LSP"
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
    (kbd "C-g") #'lspmux-async-hide)
  (evil-define-minor-mode-key 'normal 'lspmux-async-mode
    (kbd "gd") #'lspmux-async-definition
    (kbd "M-.") #'lspmux-async-definition
    (kbd "gh") #'lspmux-async-hover))

;; 文档走 iys-notify 时，翻候选不要把通知关掉。没有这个包则只 message。
(with-eval-after-load 'iys-notify
  (dolist (cmd '(lspmux-async-next lspmux-async-prev lspmux-async-hover))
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

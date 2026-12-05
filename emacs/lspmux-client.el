;;; lspmux-client.el --- lspmux 客户端 -*- lexical-binding: t; -*-

;;; Commentary:
;; 直接拉起 lspmux。传输层用内置 jsonrpc.el，不依赖 eglot。
;; 连接、文档同步、诊断和命令在这里；补全菜单在 lspmux-async.el。

;;; Code:

(require 'cl-lib)
(require 'eldoc)
(require 'flymake)
(require 'jsonrpc)
(require 'project)
(require 'subr-x)
(require 'url-parse)
(require 'url-util)

(defgroup lspmux-client nil
  "lspmux 客户端。"
  :group 'tools)

(defcustom lspmux-client-program "lspmux"
  "lspmux 可执行文件。"
  :type 'string
  :group 'lspmux-client)

(defcustom lspmux-client-args nil
  "传给 lspmux 的参数。"
  :type '(repeat string)
  :group 'lspmux-client)

(defcustom lspmux-client-auto-index nil
  "打开文件时是否让 lspmux 自动建 tags 索引。"
  :type 'boolean
  :group 'lspmux-client)

(defcustom lspmux-client-connect-timeout 15
  "initialize 超时秒数。"
  :type 'number
  :group 'lspmux-client)

(defcustom lspmux-client-request-timeout 3
  "同步请求超时秒数。"
  :type 'number
  :group 'lspmux-client)

(defcustom lspmux-client-format-timeout 10
  "格式化请求超时秒数。"
  :type 'number
  :group 'lspmux-client)

(defcustom lspmux-client-events-buffer-size 0
  "jsonrpc 事件缓冲大小，0 为关闭。"
  :type 'integer
  :group 'lspmux-client)

(defcustom lspmux-client-enable-flymake t
  "托管 buffer 是否启用 flymake。"
  :type 'boolean
  :group 'lspmux-client)

(defcustom lspmux-client-enable-eldoc t
  "托管 buffer 是否启用 signature eldoc。"
  :type 'boolean
  :group 'lspmux-client)

(defvar lspmux-client-config nil
  "叠到 lspmux 默认表上的配置，结构同 lspmux.toml。")

(defvar lspmux-client-workspace-configuration nil
  "workspace/configuration 的回答；按 section 关键字索引的 plist。")

(defvar lspmux-client-notification-functions nil
  "处理 lspmux/* 通知的 abnormal hook，参数 (CONN METHOD PARAMS)。")

(defvar lspmux-client-managed-mode-hook nil
  "lspmux-client-mode 启用后运行。")

(defvar lspmux-client--connections (make-hash-table :test 'eq))
(defvar lspmux-client--workspaces (make-hash-table :test 'equal))
(defvar lspmux-client--shutting-down nil)

(cl-defstruct (lspmux-client--workspace
               (:constructor lspmux-client--make-workspace))
  root
  root-uri
  name
  conn
  process
  capabilities
  buffers
  diagnostics)

(defvar-local lspmux-client--workspace nil)
(defvar-local lspmux-client--uri nil)
(defvar-local lspmux-client--language-id nil)
(defvar-local lspmux-client--version 0)
(defvar-local lspmux-client--opened nil)
(defvar-local lspmux-client--before-change nil)
(defvar-local lspmux-client--flymake-report nil)
(defvar-local lspmux-client--flymake-enabled nil)

(defconst lspmux-client-language-id-alist
  '((c-mode . "c")
    (c-ts-mode . "c")
    (c++-mode . "cpp")
    (c++-ts-mode . "cpp")
    (python-mode . "python")
    (python-ts-mode . "python")
    (js-mode . "javascript")
    (js-ts-mode . "javascript")
    (typescript-mode . "typescript")
    (typescript-ts-mode . "typescript")
    (tsx-ts-mode . "typescriptreact")
    (go-mode . "go")
    (go-ts-mode . "go")
    (go-dot-mod-mode . "go.mod")
    (go-mod-ts-mode . "go.mod")
    (go-dot-work-mode . "go.work")
    (go-work-ts-mode . "go.work")
    (rust-mode . "rust")
    (rust-ts-mode . "rust")
    (html-mode . "html")
    (html-ts-mode . "html")
    (mhtml-mode . "html")
    (mhtml-ts-mode . "html")
    (css-mode . "css")
    (css-ts-mode . "css")
    (sh-mode . "shellscript")
    (bash-ts-mode . "shellscript")
    (java-mode . "java")
    (java-ts-mode . "java"))
  "major-mode 到 LSP languageId。")

(defun lspmux-client--language-id ()
  (or (alist-get major-mode lspmux-client-language-id-alist)
      (let ((name (symbol-name major-mode)))
        (cond ((string-suffix-p "-ts-mode" name)
               (substring name 0 (- (length name) 8)))
              ((string-suffix-p "-mode" name)
               (substring name 0 (- (length name) 5)))
              (t name)))))

(defun lspmux-client--utf16-length (string)
  (let ((n 0))
    (dolist (char (string-to-list string) n)
      (setq n (+ n (if (> char #xFFFF) 2 1))))))

(defun lspmux-client-pos-to-lsp-position (&optional pos)
  "把 POS 转成 LSP Position。"
  (save-excursion
    (save-restriction
      (widen)
      (when pos (goto-char pos))
      (list :line (1- (line-number-at-pos))
            :character (lspmux-client--utf16-length
                        (buffer-substring-no-properties
                         (line-beginning-position) (point)))))))

(defun lspmux-client-lsp-position-to-point (pos &optional markers)
  "把 LSP Position POS 转成 point；MARKERS 为真时返回 marker。"
  (save-excursion
    (save-restriction
      (widen)
      (goto-char (point-min))
      (forward-line (min most-positive-fixnum (or (plist-get pos :line) 0)))
      (unless (eobp)
        (let ((target (or (plist-get pos :character) 0))
              (col 0))
          (while (and (< col target) (not (eolp)))
            (setq col (+ col (if (> (char-after) #xFFFF) 2 1)))
            (forward-char 1))))
      (if markers (copy-marker (point)) (point)))))

(defun lspmux-client-range-region (range &optional markers)
  "把 LSP Range 转成 (BEG . END)。"
  (cons (lspmux-client-lsp-position-to-point (plist-get range :start) markers)
        (lspmux-client-lsp-position-to-point (plist-get range :end) markers)))

(defun lspmux-client--uri-string (uri)
  (if (keywordp uri) (substring (symbol-name uri) 1) uri))

(defun lspmux-client-path-to-uri (path)
  "把 PATH 转成 file URI。"
  (let* ((path (expand-file-name path))
         (path (if (memq system-type '(windows-nt ms-dos))
                   (concat "/" (subst-char-in-string ?\\ ?/ path))
                 path)))
    (concat "file://" (url-hexify-string path url-path-allowed-chars))))

(defun lspmux-client-uri-to-path (uri)
  "把 file URI 转成路径；非 file URI 原样返回。"
  (let* ((uri (lspmux-client--uri-string uri))
         (url (and uri (url-generic-parse-url uri))))
    (if (and url (equal "file" (url-type url)))
        (let ((path (url-unhex-string (or (url-filename url) ""))))
          (if (memq system-type '(windows-nt ms-dos))
              (let ((path (if (string-match "\\`/\\([A-Za-z]:\\)" path)
                              (substring path 1)
                            path)))
                (subst-char-in-string ?/ ?\\ path))
            path))
      uri)))

(defun lspmux-client--project-root ()
  (let ((project (project-current nil)))
    (file-name-as-directory
     (expand-file-name
      (if project (project-root project) default-directory)))))

(defun lspmux-client-current-connection ()
  "当前 buffer 的 lspmux 连接；没有则 nil。"
  (let ((ws (bound-and-true-p lspmux-client--workspace)))
    (and ws
         (lspmux-client--workspace-conn ws)
         (jsonrpc-running-p (lspmux-client--workspace-conn ws))
         (lspmux-client--workspace-conn ws))))

(defun lspmux-client-current-uri ()
  (or (bound-and-true-p lspmux-client--uri)
      (and buffer-file-name
           (lspmux-client-path-to-uri buffer-file-name))))

(defun lspmux-client--require-connection ()
  (or (lspmux-client-current-connection)
      (user-error "当前 buffer 没有 lspmux 连接")))

(defun lspmux-client-notify (conn method params)
  (jsonrpc-notify conn method params))

(defun lspmux-client-request (conn method params &rest args)
  (apply #'jsonrpc-request conn method params args))

(defun lspmux-client-async-request (conn method params &rest args)
  (apply #'jsonrpc-async-request conn method params args))

(defun lspmux-client-capability-p (conn cap)
  (let* ((ws (gethash conn lspmux-client--connections))
         (caps (and ws (lspmux-client--workspace-capabilities ws)))
         (value (and caps (plist-get caps cap))))
    (and value (not (eq value :json-false)))))

(defun lspmux-client--client-capabilities ()
  (list
   :workspace
   (list :applyEdit t
         :workspaceEdit (list :documentChanges t)
         :configuration t
         :workspaceFolders t
         :executeCommand (list :dynamicRegistration :json-false)
         :symbol (list :symbolKind
                       (list :valueSet (vconcat (number-sequence 1 26)))))
   :textDocument
   (list :synchronization
         (list :dynamicRegistration :json-false
               :willSave :json-false
               :willSaveWaitUntil :json-false
               :didSave t)
         :completion
         (list :dynamicRegistration :json-false
               :completionItem
               (list :snippetSupport t
                     :commitCharactersSupport t
                     :documentationFormat ["markdown" "plaintext"]
                     :deprecatedSupport t
                     :preselectSupport t
                     :tagSupport (list :valueSet [1])
                     :insertReplaceSupport t
                     :labelDetailsSupport t
                     :resolveSupport
                     (list :properties ["documentation" "detail"
                                        "additionalTextEdits"]))
               :completionItemKind
               (list :valueSet (vconcat (number-sequence 1 25)))
               :contextSupport t)
         :hover (list :dynamicRegistration :json-false
                      :contentFormat ["markdown" "plaintext"])
         :signatureHelp
         (list :dynamicRegistration :json-false
               :signatureInformation
               (list :documentationFormat ["markdown" "plaintext"]
                     :parameterInformation (list :labelOffsetSupport t))
               :contextSupport t)
         :definition (list :dynamicRegistration :json-false :linkSupport t)
         :references (list :dynamicRegistration :json-false)
         :documentHighlight (list :dynamicRegistration :json-false)
         :documentSymbol
         (list :dynamicRegistration :json-false
               :hierarchicalDocumentSymbolSupport t
               :symbolKind
               (list :valueSet (vconcat (number-sequence 1 26))))
         :codeAction
         (list :dynamicRegistration :json-false
               :codeActionLiteralSupport
               (list :codeActionKind
                     (list :valueSet
                           ["quickfix" "refactor" "refactor.extract"
                            "refactor.inline" "refactor.rewrite" "source"
                            "source.organizeImports" "source.fixAll"]))
               :isPreferredSupport t
               :disabledSupport t
               :dataSupport t)
         :formatting (list :dynamicRegistration :json-false)
         :rangeFormatting (list :dynamicRegistration :json-false)
         :rename (list :dynamicRegistration :json-false :prepareSupport t)
         :publishDiagnostics
         (list :relatedInformation t
               :versionSupport t
               :codeDescriptionSupport t
               :dataSupport t))
   :window
   (list :workDoneProgress t
         :showMessage
         (list :messageActionItem (list :additionalPropertiesSupport t)))
   :general (list :positionEncodings ["utf-16"])))

(defun lspmux-client--initialization-options ()
  (let ((opts (list :autoIndex (if lspmux-client-auto-index t :json-false))))
    (when lspmux-client-config
      (setq opts (append opts (list :config lspmux-client-config))))
    opts))

(defun lspmux-client--initialize-params (root root-uri)
  (list :processId (emacs-pid)
        :clientInfo (list :name "lspmux-client" :version "0.1")
        :rootPath root
        :rootUri root-uri
        :workspaceFolders
        (vector (list :uri root-uri
                      :name (file-name-nondirectory
                             (directory-file-name root))))
        :capabilities (lspmux-client--client-capabilities)
        :initializationOptions (lspmux-client--initialization-options)))

(defun lspmux-client--forget-workspace (ws)
  (when-let* ((conn (lspmux-client--workspace-conn ws)))
    (remhash conn lspmux-client--connections))
  (remhash (lspmux-client--workspace-root ws) lspmux-client--workspaces)
  (maphash
   (lambda (_uri buffer)
     (when (buffer-live-p buffer)
       (with-current-buffer buffer
         (when (eq lspmux-client--workspace ws)
           (setq lspmux-client--workspace nil)))))
   (lspmux-client--workspace-buffers ws)))

(defun lspmux-client--on-shutdown (conn)
  (let ((ws (gethash conn lspmux-client--connections)))
    (when ws
      (lspmux-client--forget-workspace ws)
      (unless lspmux-client--shutting-down
        (message "[lspmux] %s 已退出"
                 (lspmux-client--workspace-name ws))))))

(defun lspmux-client--start-workspace (root)
  (let* ((root (file-name-as-directory (expand-file-name root)))
         (root-uri (lspmux-client-path-to-uri root))
         (name (format "lspmux[%s]"
                       (file-name-nondirectory (directory-file-name root))))
         (stderr (get-buffer-create (format "*%s stderr*" name)))
         (process (make-process
                   :name name
                   :command (append (list lspmux-client-program)
                                    lspmux-client-args)
                   :connection-type 'pipe
                   :coding 'utf-8-emacs-unix
                   :noquery t
                   :stderr stderr))
         (ws (lspmux-client--make-workspace
              :root root
              :root-uri root-uri
              :name name
              :process process
              :buffers (make-hash-table :test 'equal)
              :diagnostics (make-hash-table :test 'equal))))
    (let ((conn (make-instance
                 'jsonrpc-process-connection
                 :name name
                 :process process
                 :notification-dispatcher #'lspmux-client--on-notification
                 :request-dispatcher #'lspmux-client--on-request
                 :events-buffer-config
                 (list :size lspmux-client-events-buffer-size :format 'short)
                 :on-shutdown #'lspmux-client--on-shutdown)))
      (setf (lspmux-client--workspace-conn ws) conn)
      (puthash conn ws lspmux-client--connections)
      (puthash root ws lspmux-client--workspaces)
      (condition-case err
          (let ((result (jsonrpc-request
                         conn :initialize
                         (lspmux-client--initialize-params root root-uri)
                         :timeout lspmux-client-connect-timeout)))
            (setf (lspmux-client--workspace-capabilities ws)
                  (plist-get result :capabilities))
            (jsonrpc-notify conn :initialized (make-hash-table :test 'equal))
            ws)
        (error
         (lspmux-client--forget-workspace ws)
         (ignore-errors (jsonrpc-shutdown conn))
         (ignore-errors (delete-process process))
         (signal (car err) (cdr err)))))))

(defun lspmux-client--workspace-for-buffer ()
  (or (let ((ws (bound-and-true-p lspmux-client--workspace)))
        (and ws
             (let ((conn (lspmux-client--workspace-conn ws)))
               (and conn (jsonrpc-running-p conn) ws))))
      (let* ((root (lspmux-client--project-root))
             (ws (gethash root lspmux-client--workspaces)))
        (unless (and ws
                     (let ((conn (lspmux-client--workspace-conn ws)))
                       (and conn (jsonrpc-running-p conn))))
          (when ws (lspmux-client--forget-workspace ws))
          (setq ws (lspmux-client--start-workspace root)))
        (setq lspmux-client--workspace ws))))

(defun lspmux-client--buffer-for-uri (ws uri)
  (or (gethash uri (lspmux-client--workspace-buffers ws))
      (let ((path (ignore-errors (lspmux-client-uri-to-path uri))))
        (when path
          (cl-find-if
           (lambda (buffer)
             (and (buffer-live-p buffer)
                  (buffer-file-name buffer)
                  (eq t (compare-strings path nil nil
                                         (buffer-file-name buffer) nil nil t))))
           (let (buffers)
             (maphash (lambda (_uri buffer) (push buffer buffers))
                      (lspmux-client--workspace-buffers ws))
             buffers))))))

(defun lspmux-client--publish-diagnostics (ws params)
  (when ws
    (let* ((uri (lspmux-client--uri-string (plist-get params :uri)))
           (buffer (lspmux-client--buffer-for-uri ws uri))
           (version (plist-get params :version))
           (current (and (buffer-live-p buffer)
                         (buffer-local-value 'lspmux-client--version buffer)))
           (key (if (buffer-live-p buffer)
                    (buffer-local-value 'lspmux-client--uri buffer)
                  uri))
           (diags (append (plist-get params :diagnostics) nil)))
      (when (or (null version) (null current) (= version current))
        (puthash key diags (lspmux-client--workspace-diagnostics ws))
        (when (buffer-live-p buffer)
          (with-current-buffer buffer
            (when (bound-and-true-p flymake-mode)
              (ignore-errors (flymake-start)))))))))

(defun lspmux-client--flymake-backend (report-fn &rest _args)
  (setq-local lspmux-client--flymake-report report-fn)
  (funcall report-fn (lspmux-client--flymake-diagnostics)))

(defun lspmux-client--flymake-diagnostics ()
  (let* ((ws lspmux-client--workspace)
         (uri lspmux-client--uri)
         (diags (and ws uri
                     (gethash uri (lspmux-client--workspace-diagnostics ws)))))
    (delq nil (mapcar #'lspmux-client--flymake-diagnostic diags))))

(defun lspmux-client--flymake-diagnostic (diag)
  (when-let* ((range (plist-get diag :range)))
    (let* ((beg (lspmux-client-lsp-position-to-point (plist-get range :start)))
           (end (max beg (lspmux-client-lsp-position-to-point
                          (plist-get range :end))))
           (severity (plist-get diag :severity))
           (type (pcase severity
                   (1 :error)
                   (2 :warning)
                   ((or 3 4) :note)
                   (_ :warning)))
           (message (or (plist-get diag :message) ""))
           (source (plist-get diag :source))
           (text (if source (format "[%s] %s" source message) message)))
      (flymake-make-diagnostic (current-buffer) beg end type text))))

(defun lspmux-client--on-notification (conn method params)
  (let ((ws (gethash conn lspmux-client--connections)))
    (pcase method
      ('textDocument/publishDiagnostics
       (condition-case err
           (lspmux-client--publish-diagnostics ws params)
         (error
          (message "[lspmux] diagnostics: %s"
                   (error-message-string err)))))
      ('window/showMessage
       (message "[lspmux] %s" (plist-get params :message)))
      ('window/logMessage
       (when (<= (or (plist-get params :type) 4) 2)
         (message "[lspmux] %s" (plist-get params :message))))
      ('$/progress nil)
      ('telemetry/event nil)
      (_
       (condition-case err
           (run-hook-with-args 'lspmux-client-notification-functions
                               conn method params)
         (error
          (message "[lspmux] %s: %s" method (error-message-string err))))))))

(defun lspmux-client--configuration-value (section)
  (let* ((key (and section (intern (concat ":" section))))
         (value (if key
                    (and (plist-member lspmux-client-workspace-configuration key)
                         (plist-get lspmux-client-workspace-configuration key))
                  lspmux-client-workspace-configuration)))
    (cond ((null value) (make-hash-table :test 'equal))
          (t value))))

(defun lspmux-client--configuration (params)
  (let ((items (append (plist-get params :items) nil)))
    (vconcat
     (mapcar (lambda (item)
               (lspmux-client--configuration-value
                (plist-get item :section)))
             items))))

(defun lspmux-client--apply-text-edits (buffer edits)
  (with-current-buffer buffer
    (save-excursion
      (atomic-change-group
        (let (items)
          (dolist (edit (append edits nil))
            (let ((range (or (plist-get edit :range)
                             (plist-get edit :replace)))
                  (text (or (plist-get edit :newText) "")))
              (when range
                (let ((bounds (lspmux-client-range-region range 'markers)))
                  (push (list text (car bounds) (cdr bounds)) items)))))
          (dolist (item (sort items
                              (lambda (a b)
                                (> (marker-position (nth 1 a))
                                   (marker-position (nth 1 b))))))
            (goto-char (nth 1 item))
            (delete-region (nth 1 item) (nth 2 item))
            (insert (nth 0 item))))))))

(defun lspmux-client--apply-document-change (change)
  (let ((kind (plist-get change :kind)))
    (pcase kind
      ("create"
       (let ((path (lspmux-client-uri-to-path (plist-get change :uri))))
         (unless (file-exists-p path)
           (make-directory (file-name-directory path) t)
           (write-region "" nil path nil 'silent))))
      ("rename"
       (let ((old (lspmux-client-uri-to-path (plist-get change :oldUri)))
             (new (lspmux-client-uri-to-path (plist-get change :newUri))))
         (when-let* ((buffer (find-buffer-visiting old)))
           (with-current-buffer buffer
             (set-visited-file-name new t t)))
         (rename-file old new t)))
      ("delete"
       (let ((path (lspmux-client-uri-to-path (plist-get change :uri))))
         (when-let* ((buffer (find-buffer-visiting path)))
           (kill-buffer buffer))
         (delete-file path t)))
      (_
       (let* ((doc (plist-get change :textDocument))
              (path (lspmux-client-uri-to-path (plist-get doc :uri))))
         (when path
           (lspmux-client--apply-text-edits
            (find-file-noselect path)
            (plist-get change :edits))))))))

(defun lspmux-client--apply-workspace-edit (edit)
  (let ((changes (plist-get edit :changes))
        (document-changes (append (plist-get edit :documentChanges) nil)))
    (when changes
      (cl-loop for (uri edits) on changes by #'cddr
               do (let ((path (lspmux-client-uri-to-path uri)))
                    (when path
                      (lspmux-client--apply-text-edits
                       (find-file-noselect path) edits)))))
    (dolist (change document-changes)
      (lspmux-client--apply-document-change change))
    t))

(defun lspmux-client--on-request (conn method params)
  (let ((ws (gethash conn lspmux-client--connections)))
    (pcase method
      ('workspace/configuration
       (lspmux-client--configuration params))
      ('workspace/applyEdit
       (condition-case err
           (progn
             (lspmux-client--apply-workspace-edit (plist-get params :edit))
             (list :applied t))
         (error
          (list :applied :json-false
                :failureReason (error-message-string err)))))
      ('workspace/workspaceFolders
       (when ws
         (vector (list :uri (lspmux-client--workspace-root-uri ws)
                       :name (lspmux-client--workspace-name ws)))))
      ('window/workDoneProgress/create nil)
      ('window/showMessageRequest nil)
      ('client/registerCapability nil)
      ('workspace/codeLens/refresh nil)
      ('workspace/semanticTokens/refresh nil)
      ('workspace/inlayHint/refresh nil)
      ('workspace/diagnostic/refresh nil)
      (_ nil))))

(defun lspmux-client--send-configuration ()
  (when-let* ((conn (lspmux-client-current-connection)))
    (ignore-errors
      (jsonrpc-notify
       conn :workspace/didChangeConfiguration
       (list :settings (or lspmux-client-workspace-configuration
                           (make-hash-table :test 'equal)))))))

(defun lspmux-client--did-open ()
  (let* ((ws lspmux-client--workspace)
         (conn (and ws (lspmux-client--workspace-conn ws)))
         (uri lspmux-client--uri)
         (text (buffer-substring-no-properties (point-min) (point-max))))
    (when (and conn uri)
      (setq lspmux-client--version 1
            lspmux-client--opened t)
      (puthash uri (current-buffer) (lspmux-client--workspace-buffers ws))
      (condition-case err
          (jsonrpc-notify
           conn :textDocument/didOpen
           (list :textDocument
                 (list :uri uri
                       :languageId lspmux-client--language-id
                       :version 1
                       :text text)))
        (error (message "[lspmux] didOpen: %s" (error-message-string err))))
      (lspmux-client--send-configuration))))

(defun lspmux-client--did-close ()
  (when lspmux-client--opened
    (let* ((ws lspmux-client--workspace)
           (conn (and ws (lspmux-client--workspace-conn ws)))
           (uri lspmux-client--uri))
      (when (and conn uri (jsonrpc-running-p conn))
        (ignore-errors
          (jsonrpc-notify conn :textDocument/didClose
                          (list :textDocument (list :uri uri)))))
      (when (and ws uri)
        (remhash uri (lspmux-client--workspace-buffers ws))
        (remhash uri (lspmux-client--workspace-diagnostics ws))))
    (setq lspmux-client--opened nil)))

(defun lspmux-client--before-change (beg end)
  (when lspmux-client--opened
    (setq lspmux-client--before-change
          (list :start (lspmux-client-pos-to-lsp-position beg)
                :end (lspmux-client-pos-to-lsp-position end)))))

(defun lspmux-client--after-change (beg end _old-length)
  (when (and lspmux-client--opened lspmux-client--before-change)
    (let ((range lspmux-client--before-change)
          (text (buffer-substring-no-properties beg end)))
      (setq lspmux-client--before-change nil)
      (when-let* ((conn (lspmux-client-current-connection)))
        (cl-incf lspmux-client--version)
        (ignore-errors
          (jsonrpc-notify
           conn :textDocument/didChange
           (list :textDocument
                 (list :uri lspmux-client--uri
                       :version lspmux-client--version)
                 :contentChanges
                 (vector (list :range range :text text)))))))))

(defun lspmux-client--after-save ()
  (when (and lspmux-client--opened lspmux-client--workspace)
    (when-let* ((conn (lspmux-client-current-connection)))
      (ignore-errors
        (jsonrpc-notify
         conn :textDocument/didSave
         (list :textDocument (list :uri lspmux-client--uri)
               :text (buffer-substring-no-properties
                      (point-min) (point-max))))))))

(defun lspmux-client--markup (contents)
  (cond
   ((null contents) nil)
   ((stringp contents) contents)
   ((vectorp contents)
    (string-join
     (delq nil (mapcar #'lspmux-client--markup contents)) "\n\n"))
   ((listp contents) (plist-get contents :value))
   (t nil)))

(defun lspmux-client--format-signature (result)
  (when-let* ((signatures (append (plist-get result :signatures) nil))
              (signature (nth (or (plist-get result :activeSignature) 0)
                              signatures)))
    (let* ((label (or (plist-get signature :label) ""))
           (active (or (plist-get result :activeParameter) 0))
           (parameters (append (plist-get signature :parameters) nil))
           (parameter (nth active parameters)))
      (when parameter
        (let ((plabel (plist-get parameter :label)))
          (cond
           ((stringp plabel)
            (when-let* ((start (string-match (regexp-quote plabel) label)))
              (add-face-text-property
               start (+ start (length plabel))
               'eldoc-highlight-function-argument nil label)))
           ((vectorp plabel)
            (add-face-text-property
             (aref plabel 0) (aref plabel 1)
             'eldoc-highlight-function-argument nil label)))))
      (let ((documentation
             (lspmux-client--markup
              (plist-get signature :documentation))))
        (if documentation (concat label "\n" documentation) label)))))

(defun lspmux-client-eldoc-signature (callback &rest _ignored)
  (let ((conn (lspmux-client-current-connection))
        (buffer (current-buffer)))
    (when (and conn (nth 1 (syntax-ppss)))
      (condition-case nil
          (progn
            (jsonrpc-async-request
             conn :textDocument/signatureHelp
             (list :textDocument (list :uri (lspmux-client-current-uri))
                   :position (lspmux-client-pos-to-lsp-position))
             :success-fn
             (lambda (result)
               (when (buffer-live-p buffer)
                 (with-current-buffer buffer
                   (let ((text (lspmux-client--format-signature result)))
                     (if text
                         (funcall callback text :echo text)
                       (funcall callback nil))))))
             :error-fn
             (lambda (&rest _)
               (when (buffer-live-p buffer)
                 (with-current-buffer buffer (funcall callback nil))))
             :timeout-fn
             (lambda ()
               (when (buffer-live-p buffer)
                 (with-current-buffer buffer (funcall callback nil))))
             :timeout lspmux-client-request-timeout)
            t)
        (error nil)))))

(defun lspmux-client--execute-command (conn command)
  (when-let* ((name (plist-get command :command)))
    (let ((arguments (append (plist-get command :arguments) nil))
          (origin (plist-get command :lspmuxServer)))
      (ignore-errors
        (jsonrpc-async-request
         conn :workspace/executeCommand
         (append (list :command name)
                 (and origin (list :lspmuxServer origin))
                 (and arguments (list :arguments arguments)))
         :success-fn #'ignore
         :error-fn (lambda (&rest _) nil)
         :timeout-fn #'ignore)))))

(defun lspmux-client-code-action (beg end)
  "在当前区域请求 code action。"
  (interactive "r")
  (let* ((conn (lspmux-client--require-connection))
         (params
          (list :textDocument (list :uri (lspmux-client-current-uri))
                :range (list :start (lspmux-client-pos-to-lsp-position beg)
                             :end (lspmux-client-pos-to-lsp-position end))
                :context
                (list :diagnostics
                      (append
                       (and lspmux-client--workspace
                            lspmux-client--uri
                            (gethash lspmux-client--uri
                                     (lspmux-client--workspace-diagnostics
                                      lspmux-client--workspace)))
                       nil))))
         (actions (append
                   (lspmux-client-request
                    conn :textDocument/codeAction params
                    :timeout lspmux-client-request-timeout)
                   nil)))
    (if (null actions)
        (message "没有 code action")
      (let* ((choices
              (mapcar (lambda (action)
                        (let ((title (or (plist-get action :title) ""))
                              (kind (plist-get action :kind)))
                          (cons (if kind (format "%s  [%s]" title kind) title)
                                action)))
                      actions))
             (choice (completing-read "Code action: "
                                      (mapcar #'car choices) nil t))
             (action (cdr (assoc choice choices))))
        (when action
          (when-let* ((edit (plist-get action :edit)))
            (lspmux-client--apply-workspace-edit edit))
          (when-let* ((command (plist-get action :command)))
            (lspmux-client--execute-command conn command)))))))

(defun lspmux-client-rename (new-name)
  "重命名光标处符号为 NEW-NAME。"
  (interactive
   (list (read-string
          (format "重命名为%s: "
                  (if-let* ((symbol (thing-at-point 'symbol t)))
                      (format " %s" symbol)
                    "")))))
  (let* ((conn (lspmux-client--require-connection))
         (buffer (current-buffer))
         (params
          (list :textDocument (list :uri (lspmux-client-current-uri))
                :position (lspmux-client-pos-to-lsp-position)
                :newName new-name)))
    (jsonrpc-async-request
     conn :textDocument/rename params
     :success-fn
     (lambda (edit)
       (when (buffer-live-p buffer)
         (with-current-buffer buffer
           (if edit
               (progn
                 (lspmux-client--apply-workspace-edit edit)
                 (message "重命名完成"))
             (message "没有重命名结果")))))
     :error-fn
     (lambda (&rest args)
       (message "重命名失败: %s" args))
     :timeout-fn
     (lambda () (message "重命名超时"))
     :timeout lspmux-client-format-timeout)))

(defun lspmux-client--format (region)
  (let* ((conn (lspmux-client--require-connection))
         (buffer (current-buffer))
         (method (if region
                     :textDocument/rangeFormatting
                   :textDocument/formatting))
         (params
          (append
           (list :textDocument (list :uri (lspmux-client-current-uri))
                 :options (list :tabSize (max 1 tab-width)
                                :insertSpaces (not indent-tabs-mode)))
           (when region
             (list :range
                   (list :start (lspmux-client-pos-to-lsp-position
                                 (car region))
                         :end (lspmux-client-pos-to-lsp-position
                               (cdr region))))))))
    (jsonrpc-async-request
     conn method params
     :success-fn
     (lambda (edits)
       (when (buffer-live-p buffer)
         (with-current-buffer buffer
           (if (and edits (> (length edits) 0))
               (progn
                 (lspmux-client--apply-text-edits buffer edits)
                 (message "格式化完成"))
             (message "没有格式化编辑")))))
     :error-fn
     (lambda (&rest args)
       (message "格式化失败: %s" args))
     :timeout-fn
     (lambda () (message "格式化超时"))
     :timeout lspmux-client-format-timeout)))

(defun lspmux-client-format-buffer ()
  "格式化当前 buffer。"
  (interactive)
  (lspmux-client--format nil))

(defun lspmux-client-format-region (beg end)
  "格式化当前区域。"
  (interactive "r")
  (lspmux-client--format (cons beg end)))

(defun lspmux-client--enable ()
  (unless buffer-file-name
    (user-error "lspmux 只用于文件 buffer"))
  (when (file-remote-p buffer-file-name)
    (user-error "lspmux 暂不支持远程文件"))
  (setq lspmux-client--language-id (lspmux-client--language-id)
        lspmux-client--uri (lspmux-client-path-to-uri buffer-file-name))
  (setq lspmux-client--workspace (lspmux-client--workspace-for-buffer))
  (add-hook 'before-change-functions #'lspmux-client--before-change nil t)
  (add-hook 'after-change-functions #'lspmux-client--after-change nil t)
  (add-hook 'after-save-hook #'lspmux-client--after-save nil t)
  (add-hook 'kill-buffer-hook #'lspmux-client--did-close nil t)
  (add-hook 'flymake-diagnostic-functions
            #'lspmux-client--flymake-backend nil t)
  (when lspmux-client-enable-flymake
    (unless (bound-and-true-p flymake-mode)
      (setq lspmux-client--flymake-enabled t)
      (flymake-mode 1))
    (ignore-errors (flymake-start)))
  (when lspmux-client-enable-eldoc
    (add-hook 'eldoc-documentation-functions
              #'lspmux-client-eldoc-signature nil t)
    (eldoc-mode 1))
  (lspmux-client--did-open)
  (run-hooks 'lspmux-client-managed-mode-hook))

(defun lspmux-client--disable ()
  (lspmux-client--did-close)
  (remove-hook 'before-change-functions #'lspmux-client--before-change t)
  (remove-hook 'after-change-functions #'lspmux-client--after-change t)
  (remove-hook 'after-save-hook #'lspmux-client--after-save t)
  (remove-hook 'kill-buffer-hook #'lspmux-client--did-close t)
  (remove-hook 'flymake-diagnostic-functions
               #'lspmux-client--flymake-backend t)
  (remove-hook 'eldoc-documentation-functions
               #'lspmux-client-eldoc-signature t)
  (when lspmux-client--flymake-enabled
    (setq lspmux-client--flymake-enabled nil)
    (flymake-mode -1))
  (setq lspmux-client--workspace nil
        lspmux-client--uri nil
        lspmux-client--language-id nil
        lspmux-client--before-change nil
        lspmux-client--flymake-report nil))

;;;###autoload
(define-minor-mode lspmux-client-mode
  "当前 buffer 接 lspmux。"
  :lighter " lspmux"
  :group 'lspmux-client
  (if lspmux-client-mode
      (lspmux-client--enable)
    (lspmux-client--disable)))

(defun lspmux-client-ensure ()
  "文件 buffer 没连接时接上 lspmux。"
  (when (and buffer-file-name
             (not (bound-and-true-p lspmux-client-mode)))
    (condition-case err
        (lspmux-client-mode 1)
      (error
       (lspmux-client-mode -1)
       (message "[lspmux] %s" (error-message-string err))))))

(defun lspmux-client-reconnect ()
  "重连当前 buffer 的 lspmux。"
  (interactive)
  (when (bound-and-true-p lspmux-client-mode)
    (lspmux-client-mode -1)
    (lspmux-client-mode 1)))

(defun lspmux-client-shutdown ()
  "关掉所有 lspmux 连接。"
  (interactive)
  (let ((lspmux-client--shutting-down t)
        workspaces)
    (maphash (lambda (_root ws) (push ws workspaces))
             lspmux-client--workspaces)
    (dolist (ws workspaces)
      (when-let* ((conn (lspmux-client--workspace-conn ws))
                  (process (lspmux-client--workspace-process ws)))
        (ignore-errors
          (jsonrpc-request conn :shutdown nil :timeout 1))
        (ignore-errors
          (jsonrpc-notify conn :exit nil))
        (ignore-errors (process-send-eof process))
        (let ((deadline (+ (float-time) 1)))
          (while (and (process-live-p process)
                      (< (float-time) deadline))
            (accept-process-output nil 0.05)))
        (ignore-errors (jsonrpc-shutdown conn))))
    (clrhash lspmux-client--workspaces)
    (clrhash lspmux-client--connections)))

(defun lspmux-client-events-buffer ()
  "打开当前连接的 jsonrpc 事件缓冲。"
  (interactive)
  (if-let* ((conn (lspmux-client-current-connection)))
      (pop-to-buffer (jsonrpc-events-buffer conn))
    (user-error "当前 buffer 没有 lspmux 连接")))

(add-hook 'kill-emacs-hook #'lspmux-client-shutdown)

(provide 'lspmux-client)
;;; lspmux-client.el ends here

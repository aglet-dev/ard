(comment) @comment
(heredoc_body) @tail

(module name: (_) @name) @symbol.module
(class name: (_) @name) @symbol.class
(method name: (_) @name) @symbol.function
(singleton_method name: (_) @name) @symbol.function
(assignment left: [(constant) (scope_resolution)] @name) @symbol.const

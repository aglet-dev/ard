(comment) @comment
(decorator) @annotation
(decorated_definition definition: (_) @inner) @outer

(class_definition name: (_) @name) @symbol.class
(function_definition name: (_) @name) @symbol.function
(module (type_alias_statement left: (type) @name) @symbol.type)
(module (expression_statement (assignment left: (identifier) @name)) @symbol.variable)

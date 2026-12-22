(comment) @comment
(decorator) @attribute
(export_statement declaration: (_) @inner) @outer
; A statement that declares one name belongs to it.
(lexical_declaration . (variable_declarator) @inner .) @outer
(variable_declaration . (variable_declarator) @inner .) @outer

(function_declaration name: (_) @name) @symbol.function
(generator_function_declaration name: (_) @name) @symbol.function
(class_declaration name: (_) @name) @symbol.class
(class_body (method_definition name: (_) @name) @symbol.method)
(variable_declarator name: (identifier) @name
  value: [(arrow_function body: (_) @body)
          (function_expression body: (_) @body)
          (generator_function body: (_) @body)]) @symbol.function
(variable_declarator name: (identifier) @name
  value: (class body: (_) @body)) @symbol.class
(field_definition property: (_) @name
  value: [(arrow_function body: (_) @body)
          (function_expression body: (_) @body)]) @symbol.method

; Functions in an object, listed if that is a listed variable.
(variable_declarator value: (object
  [(method_definition name: (_) @name)
   (pair key: (_) @name
     value: [(arrow_function body: (_) @body)
             (function_expression body: (_) @body)])] @symbol.member))
(assignment_expression right: (object
  [(method_definition name: (_) @name)
   (pair key: (_) @name
     value: [(arrow_function body: (_) @body)
             (function_expression body: (_) @body)])] @symbol.member))
(export_statement value: (object
  [(method_definition name: (_) @name)
   (pair key: (_) @name
     value: [(arrow_function body: (_) @body)
             (function_expression body: (_) @body)])] @symbol.member))

; Exports without a name.
(export_statement "default"
  value: [(arrow_function body: (_) @body)
          (function_expression body: (_) @body)
          (generator_function body: (_) @body)]) @symbol.function
(export_statement "default" value: (class body: (_) @body)) @symbol.class
(export_statement "default" value: (object)) @symbol.variable

; `exports.open = ...` and `Reader.prototype.open = ...`
(program (expression_statement (assignment_expression
  left: (member_expression) @target
  right: [(arrow_function body: (_) @body)
          (function_expression body: (_) @body)
          (generator_function body: (_) @body)])) @symbol.function)
(program (expression_statement (assignment_expression
  left: (member_expression) @target
  right: (class body: (_) @body))) @symbol.class)
(program (expression_statement (assignment_expression
  left: (member_expression) @target
  right: (object))) @symbol.variable)

; Other variables count only at the top level.
(program (lexical_declaration
  (variable_declarator name: (identifier) @name value: (_)? @value) @symbol.variable))
(program (variable_declaration
  (variable_declarator name: (identifier) @name value: (_)? @value) @symbol.variable))
(program (export_statement declaration: (lexical_declaration
  (variable_declarator name: (identifier) @name) @symbol.variable)))
(program (export_statement declaration: (variable_declaration
  (variable_declarator name: (identifier) @name) @symbol.variable)))

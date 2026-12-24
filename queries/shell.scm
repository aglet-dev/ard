(comment) @comment

(function_definition name: (_) @name body: (_) @body) @symbol.function
; The signature is the name alone: a value can be a secret.
(program (variable_assignment name: (variable_name) @name ["=" "+="] @body) @symbol.variable)
(program (variable_assignments
  (variable_assignment name: (variable_name) @name ["=" "+="] @body) @symbol.variable))
(program (declaration_command
  (variable_assignment name: (variable_name) @name ["=" "+="] @body) @symbol.variable))
